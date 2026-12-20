use super::*;
use crate::{interface::Intent, options::Options};
use anyhow::Context;
use carve_net::world::{DirectoryRow, DirectoryState as State, HubSummary, Navigate, flags};
use winit::event::MouseButton;

#[test]
fn discarded_frame_keeps_live_selection_and_click_targets() -> Result<()> {
    let mut m = Lobby::new(Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.unwrap());
    m.live.map = Some(carve_net::Text::from("surf_test")?);
    m.open(Page::Settings);
    m.selected = 100;
    m.offset = 99;
    m.hits.push(Hit {
        action: Action::Resume,
        bounds: [1.; 4],
    });
    let atlas = Atlas::new(1., false)?;
    let mut data = Vec::new();
    let mut out = MenuOutput::default();
    for size in [[1280., 720.], [1920., 1080.]] {
        data.clear();
        Canvas {
            data: &mut data,
            a: &atlas,
            size,
            halo: false,
            field: None,
        }
        .pages(&mut out.begin(&m));
        assert!(!data.is_empty() && out.hits.len() > 1);
        assert_eq!((m.selected, m.offset), (100, 99));
        assert_eq!(m.hits.len(), 1);
        assert_eq!(m.hits[0].action, Action::Resume);
    }
    out.publish(&mut m);
    assert!(m.selected < m.count() && m.offset <= m.selected && m.hits.len() > 1);
    Ok(())
}

#[test]
fn hit_targets_match_visible_channels_and_follow_directory_updates() -> Result<()> {
    let mut h = HubSummary::default();
    for (i, state) in [State::Active, State::Active, State::Draining]
        .into_iter()
        .enumerate()
    {
        h.worlds.push(DirectoryRow {
            epoch: i as u32 + 1,
            state,
            channel_id: i as u16 + 1,
            label: "Channel".try_into().unwrap(),
            flags: if state == State::Draining {
                flags::WATCH_ONLY
            } else {
                flags::CHANNEL
            },
            capacity: 128,
            players: 2,
            map: Default::default(),
            tier: None,
        })
    }
    let mut menu =
        Lobby::new(Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.unwrap());
    menu.live.map = Some(carve_net::Text::from("surf_test")?);
    menu.live.epoch = 1;
    menu.live.directory(1, Some(&h));
    let atlas = Atlas::new(1., false)?;
    let mut data = Vec::new();
    let mut draw = |m: &mut Lobby| {
        data.clear();
        let mut layout = MenuOutput::default();
        Canvas {
            data: &mut data,
            a: &atlas,
            size: [1440., 918.],
            halo: false,
            field: None,
        }
        .pages(&mut layout.begin(m));
        layout.publish(m);
    };
    let click = |m: &mut Lobby, action| {
        let [x, y, w, h] = m.hits.iter().find(|r| r.action == action).unwrap().bounds;
        m.pointer(x + w * 0.5, y + h * 0.5);
        m.click(MouseButton::Left)
    };
    menu.open(Page::Home);
    draw(&mut menu);
    assert_eq!(
        click(&mut menu, Action::World(Navigate::Channel(2))),
        Intent::Navigate(Navigate::Channel(2))
    );
    assert_eq!(click(&mut menu, Action::Choose(2)), Intent::None);
    assert_eq!(click(&mut menu, Action::Choose(0)), Intent::Resume);
    h.worlds[1].flags |= flags::LOCKED;
    menu.live.directory(1, Some(&h));
    draw(&mut menu);
    assert!(
        !menu
            .hits
            .iter()
            .any(|r| r.action == Action::World(Navigate::Channel(2)))
    );
    assert_eq!(click(&mut menu, Action::Choose(1)), Intent::None);
    let mut dormant = h.worlds[0].clone();
    dormant.state = State::Dormant;
    dormant.epoch = 0;
    dormant.flags = flags::CHANNEL | flags::LOCKED;
    for i in 4..=9 {
        dormant.channel_id = i;
        h.worlds.push(dormant.clone());
    }
    h.worlds[8].flags = flags::CHANNEL;
    menu.live.directory(1, Some(&h));
    draw(&mut menu);
    assert_eq!(menu.live.worlds[7].to, None);
    assert_eq!(menu.live.worlds[8].to, Some(Navigate::Channel(9)));
    assert_eq!(click(&mut menu, Action::Choose(4)), Intent::None);
    menu.selected = 8;
    draw(&mut menu);
    assert_eq!(
        click(&mut menu, Action::World(Navigate::Channel(9))),
        Intent::Navigate(Navigate::Channel(9))
    );
    menu.selected = 0;
    for i in 10..=19 {
        dormant.channel_id = i;
        h.worlds.push(dormant.clone());
    }
    menu.live.directory(1, Some(&h));
    draw(&mut menu);
    assert!(menu.count() > menu.visible);
    menu.action(Action::Scroll(1));
    draw(&mut menu);
    assert!(menu.offset > 0);
    menu.action(Action::Scroll(-1));
    assert_eq!(menu.offset, 0);
    Ok(())
}

fn sample(kind: carve_net::menu::Kind) -> Result<Box<carve_net::menu::Sheet>> {
    use carve_net::menu::{Row, Sheet, Table};
    let mut s = Sheet::new(
        Table {
            generation: 73,
            kind,
            page: 1,
            pages: 2,
            rows: Default::default(),
        },
        Default::default(),
    );
    for name in ["surf_a", "bhop_b"] {
        s.table.rows.push(Row {
            label: name.try_into()?,
            detail: Default::default(),
        });
        if s.is_maps() {
            s.maps.push(name.try_into()?);
        }
    }
    s.stages = 3;
    s.bonuses.push(4);
    let bytes = s.encode().unwrap();
    Ok(Box::new(Sheet::decode(&bytes).unwrap()))
}

#[test]
fn keyboard_mouse_and_palette_use_the_visible_sheet() -> Result<()> {
    use carve_net::{
        Text,
        menu::{Choice, Kind, Selector},
    };
    use winit::keyboard::KeyCode::*;
    let mut m = Lobby::new(Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.unwrap());
    m.live.map = Some(carve_net::Text::from("surf_test")?);
    for (alias, page) in [
        ("!wr", Page::Ranks),
        ("!top", Page::Ranks),
        ("/maptop", Page::Ranks),
        ("sm_styles", Page::Sheet(Kind::Styles)),
        ("!maps", Page::HubMaps),
        ("!maplist", Page::HubMaps),
    ] {
        assert_eq!(Page::from_command(alias), Some(page));
    }
    for alias in [
        "!pr",
        "!r",
        "!s",
        "!b",
        "!style normal",
        "say wr",
        "say maps",
    ] {
        assert!(Page::from_command(alias).is_none());
    }
    m.table_command(Page::HubMaps, Text::from("say !maps hop")?);
    assert_eq!(m.live.query.as_str(), "hop");
    assert_eq!(m.live.request.unwrap().trim(), "say !maps hop");
    m.live.sheet = Some(sample(Kind::Maps)?);
    let atlas = Atlas::new(1., false)?;
    let mut data = Vec::new();
    let mut draw = |m: &mut Lobby| {
        data.clear();
        let mut layout = MenuOutput::default();
        Canvas {
            data: &mut data,
            a: &atlas,
            size: [1440., 918.],
            halo: false,
            field: None,
        }
        .pages(&mut layout.begin(m));
        layout.publish(m);
    };
    let click = |m: &mut Lobby, action| {
        let [x, y, w, h] = m.hits.iter().find(|r| r.action == action).unwrap().bounds;
        m.pointer(x + w * 0.5, y + h * 0.5);
        m.click(MouseButton::Left)
    };
    let cmd = |s: &str| Intent::Command(Text::from(s).unwrap());
    draw(&mut m);
    assert_eq!(
        click(&mut m, Action::Choose(1)),
        Intent::Map("bhop_b".try_into()?)
    );
    assert_eq!(m.key(Enter, None, false), Intent::Map("surf_a".try_into()?));
    m.open(Page::Ranks);
    m.live.sheet = Some(sample(Kind::Records)?);
    draw(&mut m);
    let ask = |c| {
        Intent::Ask(
            carve_net::menu::Ask {
                generation: 73,
                choice: c,
            },
            Kind::Records,
        )
    };
    assert_eq!(
        click(&mut m, Action::Ask(Choice::Watch(0))),
        ask(Choice::Watch(0))
    );
    m.key(ArrowDown, None, false);
    assert_eq!(m.key(Enter, None, false), ask(Choice::Watch(1)));
    assert_eq!(m.key(PageDown, None, false), ask(Choice::Next));
    assert_eq!(
        m.key(ArrowRight, None, false),
        ask(Choice::Board(Selector {
            stage: 1,
            ..Default::default()
        }))
    );
    assert_eq!(
        m.key(ArrowLeft, None, false),
        ask(Choice::Board(Selector {
            track: 4,
            ..Default::default()
        }))
    );
    assert_eq!(
        m.key(ArrowRight, None, true),
        ask(Choice::Board(Selector {
            style: carve_sim::Style::ALL[1],
            ..Default::default()
        }))
    );
    assert_eq!(m.key(Escape, None, false), ask(Choice::Close));
    for kind in [Kind::Styles, Kind::Saves] {
        m.open(Page::Sheet(kind));
        m.live.sheet = Some(sample(kind)?);
        m.key(ArrowDown, None, false);
        assert_eq!(
            m.key(Enter, None, false),
            Intent::Ask(m.live.sheet.as_ref().unwrap().ask(Choice::Pick(1)), kind)
        );
    }
    m.palette(true);
    m.insert("watwr");
    assert_eq!(m.key(Enter, None, false), cmd("!spec wr"));
    m.palette(true);
    m.insert("w");
    assert_eq!(m.key(Escape, None, false), Intent::Resume);
    assert!(m.palette.is_none());
    Ok(())
}

#[test]
fn unified_browse_preserves_filters_and_distinguishes_back_from_escape() -> Result<()> {
    use crate::lobby::BrowseAction as B;
    use carve_net::{
        Text,
        browse::{Ask, Catalog, Map, RANKED, Records, Row},
    };
    use winit::keyboard::KeyCode::Escape;
    let mut m = Lobby::new(Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.unwrap());
    let name = Text::from("surf_test")?;
    m.live.map = Some(name);
    let mut hub = HubSummary::default();
    hub.worlds.push(DirectoryRow {
        channel_id: 23,
        epoch: 3,
        label: "Expert".try_into()?,
        state: State::Active,
        flags: flags::CHANNEL,
        players: 4,
        capacity: 64,
        tier: Some(6),
        map: Some(name),
    });
    m.live.directory(3, Some(&hub));
    m.table_command(Page::HubMaps, Text::from("!maps test")?);
    assert_eq!(
        (m.browse.channel, m.live.query.as_str()),
        (Some(23), "test")
    );
    m.action(Action::Tier(6));
    let map = Map {
        map: name,
        tier: Some(6),
        stages: 4,
        running_channel: Some(23),
        wr_ns: Some(1000),
        ..Default::default()
    };
    m.browse.catalog = Some(Box::new(Catalog {
        total: 24,
        page: 1,
        board_label: "Main · Normal".try_into()?,
        rows: (0..24).map(|_| map).collect(),
    }));
    m.offset = 9;
    m.selected = 15;
    m.action(Action::Browse(B::Map(15)));
    assert_eq!(m.page, Page::Ranks);
    assert_eq!(m.action(Action::Browse(B::Back)), Intent::None);
    assert_eq!((m.page, m.offset, m.selected), (Page::HubMaps, 9, 15));
    assert_eq!(
        (m.browse.channel, m.browse.tiers, m.live.query.as_str()),
        (Some(23), 64, "test")
    );
    m.table_command(Page::Ranks, Text::from("!top")?);
    assert_eq!(m.key(Escape, None, false), Intent::Resume);
    m.action(Action::Browse(B::Back));
    assert_eq!((m.page, m.browse.channel), (Page::HubMaps, Some(23)));
    m.table_command(Page::Ranks, Text::from("!wr")?);
    let mut records = Box::new(Records {
        map,
        available_styles: RANKED,
        generation: 97,
        total: 5001,
        page: 6,
        pages: 501,
        group_cutoffs: carve_net::browse::cutoffs(5001),
        highlight_rank: Some(51),
        ..Default::default()
    });
    for rank in 51..=60 {
        records.rows.push(Row {
            rank,
            group: carve_net::browse::group(records.group_cutoffs, rank),
            record_token: u64::from(rank),
            player: "Runner".try_into()?,
            elapsed_ns: 1000 + u64::from(rank),
            diff_ns: u64::from(rank),
            ..Default::default()
        });
    }
    m.browse.records = Some(records);
    let atlas = Atlas::new(1., false)?;
    let mut data = Vec::new();
    for size in [[925., 570.], [1440., 918.], [2340., 995.]] {
        let mut layout = MenuOutput::default();
        for page in [
            Page::Home,
            Page::HubMaps,
            Page::Settings,
            Page::Maps,
            Page::Ranks,
        ] {
            data.clear();
            m.page = page;
            Canvas {
                data: &mut data,
                a: &atlas,
                size,
                halo: false,
                field: None,
            }
            .pages(&mut layout.begin(&m));
            layout.publish(&mut m);
            let area = Area::new(size);
            let palette = m.hits.iter().find(|h| h.action == Action::Palette).unwrap();
            assert_eq!(
                palette.bounds,
                [area.end() - 210., area.top - 134., 94., 36.]
            );
            for hit in &m.hits {
                let [x, y, w, h] = hit.bounds;
                assert!(
                    x >= 0. && y >= 0. && w > 0. && h > 0. && x + w <= size[0] && y + h <= size[1],
                    "{page:?} {size:?} {:?} {:?}",
                    hit.action,
                    hit.bounds
                );
            }
            assert!(data.len() < LIMIT);
        }
        let spec = Action::Browse(B::Record {
            generation: 97,
            index: 0,
            spec: true,
        });
        let hit = m.hits.iter().find(|hit| hit.action == spec).unwrap().bounds;
        m.pointer(hit[0] + hit[2] / 2., hit[1] + hit[3] / 2.);
        assert_eq!(
            m.click(MouseButton::Left),
            Intent::Browse(Ask::SpecRecord {
                generation: 97,
                row_index: 0,
                paused: true
            })
        );
        assert_eq!(m.page, Page::Ranks);
    }
    m.live.directory(0, None);
    m.table_command(Page::Ranks, Text::from("!wr")?);
    m.action(Action::Browse(B::Back));
    assert_eq!(m.page, Page::Maps);
    Ok(())
}

#[test]
fn workspace_exposes_room_actions_only_to_members_and_keeps_public_actions() -> Result<()> {
    use crate::lobby::BrowseAction as B;
    use carve_net::{
        Text,
        browse::{Ask, Map, Place, RANKED, Records, Status},
    };
    use winit::keyboard::KeyCode::{Enter, Escape};
    let mut m = Lobby::new(
        Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("options")?,
    );
    let name = Text::from("surf_test")?;
    let map = Text::from("surf_next")?;
    let mut hub = HubSummary::default();
    for (id, flags) in [
        (1, flags::CHANNEL),
        (2, flags::CHANNEL),
        (3, flags::WATCH_ONLY),
        (4, flags::CHANNEL | flags::RESTRICTED),
    ] {
        hub.worlds.push(DirectoryRow {
            channel_id: id,
            epoch: u32::from(id),
            state: State::Active,
            flags,
            label: "Channel".try_into()?,
            map: Some(if id == 1 { name } else { map }),
            tier: Some(2),
            capacity: 50,
            players: 4,
        });
    }
    let atlas = Atlas::new(1., false)?;
    let mut layout = MenuOutput::default();
    let mut data = Vec::new();
    let mut draw = |m: &mut Lobby| {
        data.clear();
        Canvas {
            data: &mut data,
            a: &atlas,
            size: [945., 583.],
            halo: false,
            field: None,
        }
        .pages(&mut layout.begin(m));
        layout.publish(m);
        assert!(data.len() < LIMIT);
    };
    let has = |m: &Lobby, a| m.hits.iter().any(|h| h.action == a);
    for place in [Place::Lobby, Place::Channel(1), Place::Solo] {
        for is_vip in [false, true] {
            if !is_vip && place == Place::Solo {
                continue;
            }
            m.live.status = Some(Status { is_vip, place });
            m.live.map = (place != Place::Lobby).then_some(name);
            m.live.directory(
                match place {
                    Place::Lobby => 0,
                    Place::Channel(_) => 1,
                    Place::Solo => 5,
                },
                Some(&hub),
            );
            assert_eq!(m.live.worlds.len(), 2);
            m.open(Page::Home);
            draw(&mut m);
            assert!(has(&m, Action::Disconnect));
            assert_eq!(has(&m, Action::Browse(B::Leave)), place != Place::Lobby);
            assert!(!has(&m, Action::Browse(B::Room)));
            m.palette(false);
            assert!(
                m.palette
                    .as_ref()
                    .unwrap()
                    .results
                    .iter()
                    .all(|r| r.action != Action::Browse(B::Room))
            );
            m.table_command(Page::HubMaps, Text::from("!maps")?);
            assert_eq!(m.browse.channel, (place == Place::Channel(1)).then_some(1));
            m.open(Page::Ranks);
            m.browse.records = Some(Box::new(Records {
                map: Map {
                    map,
                    running_channel: Some(2),
                    ..Default::default()
                },
                generation: 9,
                available_styles: RANKED,
                page: 1,
                pages: 1,
                ..Default::default()
            }));
            draw(&mut m);
            assert!(has(&m, Action::World(Navigate::Channel(2))));
            assert_eq!(has(&m, Action::Browse(B::Room)), is_vip);
            assert_eq!(
                m.action(Action::Browse(B::Room)),
                if is_vip {
                    Intent::Browse(Ask::Solo(map))
                } else {
                    Intent::None
                }
            );
            if place == Place::Channel(1) {
                let r = m.browse.records.as_mut().unwrap();
                r.map.running_channel = None;
                r.can_nominate = true;
                draw(&mut m);
                assert!(has(&m, Action::Browse(B::Nominate)));
                assert_eq!(has(&m, Action::Browse(B::Room)), is_vip);
            }
            if place == Place::Solo {
                m.browse.records.as_mut().unwrap().map.map = name;
                assert_eq!(
                    m.action(Action::Browse(B::Room)),
                    Intent::Browse(Ask::Leave)
                );
                let change = Intent::Browse(Ask::Solo(map));
                m.room_confirm = Some((change, 1));
                draw(&mut m);
                assert_eq!(m.hits.len(), 2);
                assert_eq!(m.key(Escape, None, false), Intent::None);
                assert!(m.room_confirm.is_none());
                m.room_confirm = Some((change, 1));
                assert_eq!(m.key(Enter, None, false), change);
            }
        }
    }
    Ok(())
}
