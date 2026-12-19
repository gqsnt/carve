use super::*;
use crate::{interface::Intent, options::Options};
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
