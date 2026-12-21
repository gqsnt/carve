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
            dropped: &mut 0,
            data: &mut data,
            a: &atlas,
            size,
            halo: false,
            field: None,
        }
        .pages(&mut out.begin(&m, size.map(|x| x as u32), None));
        assert!(!data.is_empty() && out.hits.len() > 1);
        assert_eq!((m.selected, m.offset), (100, 99));
        assert_eq!(m.hits.len(), 1);
        assert_eq!(m.hits[0].action, Action::Resume);
    }
    assert!(!m.submitted(&out, [1280, 720], None));
    assert_eq!(m.hits[0].action, Action::Resume);
    assert!(m.submitted(&out, [1920, 1080], None));
    assert!(m.selected < m.count() && m.offset <= m.selected && m.hits.len() > 1);
    m.open(Page::Home);
    assert!(!m.submitted(&out, [1920, 1080], None));
    assert!(m.hits.is_empty());
    let _ = out.begin(&m, [1920, 1080], None);
    m.set_dialog(None);
    assert!(!m.submitted(&out, [1920, 1080], None));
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
            dropped: &mut 0,
            data: &mut data,
            a: &atlas,
            size: [1440., 918.],
            halo: false,
            field: None,
        }
        .pages(&mut layout.begin(m, [1280, 720], None));
        assert!(m.submitted(&layout, [1280, 720], None));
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
            dropped: &mut 0,
            data: &mut data,
            a: &atlas,
            size: [1440., 918.],
            halo: false,
            field: None,
        }
        .pages(&mut layout.begin(m, [1280, 720], None));
        assert!(m.submitted(&layout, [1280, 720], None));
    };
    let click = |m: &mut Lobby, action| {
        let [x, y, w, h] = m.hits.iter().find(|r| r.action == action).unwrap().bounds;
        m.pointer(x + w * 0.5, y + h * 0.5);
        m.click(MouseButton::Left)
    };
    let cmd = |s: &str| Intent::command(Text::from(s).unwrap());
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
    // The old rows cannot be acted on while the tier filter is pending.
    assert!(m.browse.pending);
    assert_eq!(m.action(Action::Browse(B::Map(15))), Intent::None);
    assert_eq!(m.page, Page::HubMaps);
    m.browse.pending = false; // synthetic Catalog delivered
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
    m.live.network = true;
    m.browse.pending = false; // synthetic Records delivered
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
                dropped: &mut 0,
                data: &mut data,
                a: &atlas,
                size,
                halo: false,
                field: None,
            }
            .pages(&mut layout.begin(&m, [1280, 720], None));
            assert!(m.submitted(&layout, [1280, 720], None));
            let area = Area::new(size);
            let palette = m.hits.iter().find(|h| h.action == Action::Palette).unwrap();
            assert_eq!(
                palette.bounds,
                [area.end() - 210., area.top - 134., 94., 36.]
            );
            assert!(
                m.hits.iter().any(|h| h.action == Action::Quit),
                "{page:?} {size:?} missing Quit hit"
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
        let target = crate::link::Share::Row {
            generation: 97,
            index: 0,
        };
        let copy = m
            .hits
            .iter()
            .find(|h| h.action == Action::CopyLink(target))
            .context("missing copy button")?
            .bounds;
        m.pointer(copy[0] + copy[2] / 2., copy[1] + copy[3] / 2.);
        assert_eq!(m.click(MouseButton::Left), Intent::CopyLink(target));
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
            dropped: &mut 0,
            data: &mut data,
            a: &atlas,
            size: [945., 583.],
            halo: false,
            field: None,
        }
        .pages(&mut layout.begin(m, [1280, 720], None));
        assert!(m.submitted(&layout, [1280, 720], None));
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
                m.confirm(crate::lobby::Confirm::Room(
                    Box::new(change),
                    Default::default(),
                ));
                draw(&mut m);
                assert_eq!(m.hits.len(), 2);
                assert_eq!(m.key(Escape, None, false), Intent::None);
                assert!(m.dialog.is_none());
                m.confirm(crate::lobby::Confirm::Room(
                    Box::new(change),
                    Default::default(),
                ));
                assert_eq!(m.key(Enter, None, false), change);
            }
        }
    }
    Ok(())
}

#[test]
fn compact_tools_are_standalone_virtualized_and_use_only_visible_hits() -> Result<()> {
    use crate::lobby::{Tool, ToolAction as A};
    use carve_net::{
        Text,
        tools::{Checkpoint, Ghost},
    };
    use carve_sim::Style;
    use winit::keyboard::KeyCode::*;
    let mut m = Lobby::new(
        Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.context("config")?,
    );
    m.live.map = Some(Text::from("surf_test")?);
    m.live.tools.finish = Some((27, 35_800_000_000));
    m.live.tools.saved = [Some(49_000_000_000); 3];
    for (i, label) in ["WR", "PR", "G1", "s1", "s2", "G6"].into_iter().enumerate() {
        m.live.tools.active[i] = Some(Ghost {
            label: label.try_into()?,
            player: "Player with a long display name".try_into()?,
            elapsed_ns: 55_000_000_000,
            record_token: i as u64,
        });
    }
    for i in 1..=15 {
        m.live.tools.checkpoints.push(Checkpoint {
            stage: i,
            speed: 3241,
            elapsed_ns: u64::from(i) * 9_000_000_000,
        });
    }
    m.live.tools.selected = 15;
    let atlas = Atlas::new(1., false)?;
    let mut data = Vec::with_capacity(LIMIT);
    let mut layout = MenuOutput::default();
    let panel = |s| Intent::panel(Text::from(s).unwrap());
    for size in [[925., 570.], [1440., 918.], [2340., 995.]] {
        let mut draw = |m: &mut Lobby| {
            let paint = |m: &mut Lobby, data: &mut Vec<_>, layout: &mut MenuOutput| {
                data.clear();
                Canvas {
                    dropped: &mut 0,
                    data,
                    a: &atlas,
                    size,
                    halo: false,
                    field: None,
                }
                .pages(&mut layout.begin(m, [1280, 720], None));
                assert!(m.submitted(layout, [1280, 720], None));
            };
            for _ in 0..2 {
                paint(m, &mut data, &mut layout);
            }
            let alloc = allocation_counter::measure(|| paint(m, &mut data, &mut layout));
            assert_eq!(alloc.count_total, 0);
            assert!(!data.is_empty() && data.len() < LIMIT);
            for h in &m.hits {
                assert!(!matches!(h.action, Action::Palette | Action::Open(_)));
                let [x, y, w, h] = h.bounds;
                assert!(x >= 0. && y >= 0. && x + w <= size[0] && y + h <= size[1]);
            }
        };
        let click = |m: &mut Lobby, action| {
            let [x, y, w, h] = m
                .hits
                .iter()
                .find(|h| h.action == Action::Tool(action))
                .unwrap()
                .bounds;
            m.pointer(x + w / 2., y + h / 2.);
            assert_eq!(m.hover, Some(Action::Tool(action)));
            m.click(MouseButton::Left)
        };
        let open = |m: &mut Lobby, line, tool| {
            m.table_command(Page::from_command(line).unwrap(), Text::from(line).unwrap());
            assert_eq!(m.tool(), Some(tool));
            assert!(m.live.request.is_none());
        };
        m.open(Page::Ssj);
        assert_eq!(m.tool(), Some(Tool::Ssj));
        assert!(m.live.request.is_none());
        draw(&mut m);
        assert_eq!(
            click(&mut m, A::Trigger(crate::config::Trigger::Jump)),
            Intent::None
        );
        draw(&mut m);
        let before = m.options.profile.data.ssj;
        assert_eq!(click(&mut m, A::Jump(true)), Intent::None);
        assert_eq!(m.options.profile.data.ssj.jump, before.jump + 1);
        for i in 0..7 {
            draw(&mut m);
            assert_eq!(click(&mut m, A::Token(i)), Intent::None);
        }
        assert!(
            m.options
                .profile
                .data
                .ssj
                .tokens()
                .into_iter()
                .zip(before.tokens())
                .all(|(a, b)| a.1 != b.1)
        );
        assert_eq!(m.action(Action::Back), Intent::Resume);
        open(&mut m, "!ghost", Tool::Ghosts);
        draw(&mut m);
        assert!(
            m.hits
                .iter()
                .all(|h| !matches!(h.action, Action::Tool(A::Save(_))))
        );
        assert_eq!(click(&mut m, A::Quick(3)), panel("!ghost G1"));
        assert_eq!(click(&mut m, A::Inspect(0)), panel("!ghost inspect 1"));
        assert_eq!(click(&mut m, A::Watch(2)), panel("!spec s3"));
        assert_eq!(click(&mut m, A::Clear(2)), panel("!ghost clear s3"));
        m.live.tools.saved[2] = None;
        draw(&mut m);
        assert_eq!(click(&mut m, A::Save(2)), panel("!ghost save s3"));
        m.live.tools.saved[2] = Some(49_000_000_000);
        assert_eq!(m.key(Escape, None, false), Intent::Resume);

        for alias in ["!cp", "!saves"] {
            open(&mut m, alias, Tool::Checkpoints);
            draw(&mut m);
            assert!(m.visible < 15 && m.selected == 14 && m.offset + m.visible == 15);
            assert!(!m.hits.iter().any(|h| h.action == Action::Tool(A::Add)));
            assert_eq!(click(&mut m, A::Delete(14)), panel("!delsave 15"));
            assert_eq!(click(&mut m, A::Step(true)), Intent::None);
            assert_eq!(m.selected, 0);
            draw(&mut m);
            assert_eq!(
                click(&mut m, A::Teleport(0)),
                Intent::command(Text::from("!tele 1")?)
            );
            assert_eq!(click(&mut m, A::ClearAll), Intent::None);
            draw(&mut m);
            assert_eq!(m.hits.len(), 2);
            assert_eq!(m.key(Escape, None, false), Intent::None);
            assert!(m.dialog.is_none());
            draw(&mut m);
            assert_eq!(click(&mut m, A::ClearAll), Intent::None);
            assert_eq!(m.key(Enter, None, false), panel("!clearsaves"));
            assert_eq!(m.key(Escape, None, false), Intent::Resume);
        }
        let last = m
            .live
            .tools
            .checkpoints
            .pop()
            .context("missing checkpoint")?;
        draw(&mut m);
        assert_eq!(click(&mut m, A::Add), panel("!saveloc"));
        m.live.stance = carve_plugins::Stance::Spectate;
        draw(&mut m);
        assert!(!m.hits.iter().any(|h| h.action == Action::Tool(A::Add)));
        m.live.stance = carve_plugins::Stance::Run;
        m.live.tools.checkpoints.push(last);
        for (network, n) in [(true, 2), (false, 6)] {
            m.live.network = network;
            open(&mut m, "!style", Tool::Styles);
            draw(&mut m);
            assert_eq!(
                m.hits
                    .iter()
                    .filter(|h| matches!(h.action, Action::Style(_)))
                    .count(),
                n
            );
            assert_eq!(m.action(Action::Style(Style::Normal)), Intent::Resume);
            m.key(ArrowDown, None, false);
            assert_eq!(
                m.key(Enter, None, false),
                Intent::command(Text::from("!style Scroll")?)
            );
            assert_eq!(m.key(Escape, None, false), Intent::Resume);
        }
    }
    Ok(())
}
