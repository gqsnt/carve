use super::*;
use crate::{interface::Intent, options::Options};
use carve_net::{
    SessionId,
    world::{DirectoryRow, DirectoryState as State, HubSummary, Member, Navigate, Personal, flags},
};
use winit::event::MouseButton;

#[test]
fn hit_targets_match_visible_generation_and_follow_identity() -> Result<()> {
    let mut h = HubSummary::default();
    for (i, state) in [State::Active, State::Overtime, State::Draining]
        .into_iter()
        .enumerate()
    {
        h.worlds.push(DirectoryRow {
            epoch: i as u32 + 1,
            state,
            channel_id: 1,
            label: "Channel".try_into().unwrap(),
            flags: 0,
            capacity: 128,
            players: 2,
            map: Default::default(),
            tier: None,
        })
    }
    let mut p = Personal::default();
    p.party.push(Member {
        session: SessionId(57),
        name: Default::default(),
        epoch: 2,
    });

    let mut menu =
        Lobby::new(Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.unwrap());
    menu.in_game = true;
    menu.live.epoch = 1;
    menu.live.directory(1, Some(&h), Some(&p));
    let atlas = Atlas::new(1., false)?;
    let mut data = Vec::new();
    let mut draw = |m: &mut Lobby| {
        data.clear();
        m.hits.clear();
        Canvas {
            data: &mut data,
            a: &atlas,
            size: [1440., 918.],
            halo: false,
            field: None,
        }
        .pages(m);
    };
    let click = |m: &mut Lobby, action| {
        let [x, y, w, h] = m.hits.iter().find(|r| r.action == action).unwrap().bounds;
        m.pointer(x + w * 0.5, y + h * 0.5);
        m.click(MouseButton::Left)
    };
    menu.open(Page::Rooms);
    draw(&mut menu);
    assert_eq!(
        click(&mut menu, Action::World(Navigate::World(2))),
        Intent::Navigate(Navigate::World(2))
    );
    assert_eq!(click(&mut menu, Action::Choose(2)), Intent::None);
    assert_eq!(click(&mut menu, Action::Choose(0)), Intent::Resume);
    menu.open(Page::Home);
    draw(&mut menu);
    let join = Navigate::Join(SessionId(57));
    assert_eq!(
        click(&mut menu, Action::World(join)),
        Intent::Navigate(join)
    );
    let mut dormant = h.worlds[0].clone();
    dormant.state = State::Dormant;
    dormant.epoch = 0;
    dormant.flags = flags::CHANNEL | flags::LOCKED;
    for i in 4..=9 {
        dormant.channel_id = i;
        h.worlds.push(dormant.clone());
    }
    let mut private = h.worlds[0].clone();
    private.flags = flags::PRIVATE;
    private.epoch = 60;
    p.private_worlds.push(private);
    p.viewer_caps = 1 << 8;

    menu.live.directory(1, Some(&h), Some(&p));
    draw(&mut menu);
    assert_eq!(menu.live.worlds[7].to, None);
    assert_eq!(menu.live.worlds[8].to, Some(Navigate::Channel(9)));
    assert_eq!(menu.live.worlds[9].to, Some(Navigate::World(60)));
    assert_eq!(click(&mut menu, Action::Choose(4)), Intent::None);
    assert_eq!(
        click(&mut menu, Action::World(Navigate::Channel(9))),
        Intent::Navigate(Navigate::Channel(9))
    );
    menu.open(Page::Rooms);
    draw(&mut menu);
    assert_eq!(
        click(&mut menu, Action::World(Navigate::World(60))),
        Intent::Navigate(Navigate::World(60))
    );
    for _ in 0..10 {
        p.private_worlds.try_push(h.worlds[2].clone()).ok();
    }
    menu.live.directory(1, Some(&h), Some(&p));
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
    use carve_net::menu::{Menu, Row, Sheet};
    let mut s = Sheet::new(
        Menu {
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
fn keyboard_mouse_palette_and_vip_use_the_visible_sheet() -> Result<()> {
    use crate::lobby::Scope;
    use carve_net::{
        Text,
        menu::{Choice, Kind, Selector},
    };
    use winit::keyboard::KeyCode::*;
    let mut m = Lobby::new(Options::parse(vec!["--no-config".into(), "--no-cfg".into()])?.unwrap());
    m.in_game = true;
    for (alias, page) in [
        ("!wr", Page::Ranks),
        ("!top", Page::Ranks),
        ("/maptop", Page::Ranks),
        ("sm_styles", Page::Sheet(Kind::Styles)),
        ("say !ssj", Page::Sheet(Kind::Ssj)),
        ("!maps", Page::HubMaps),
        ("!maplist", Page::HubMaps),
        ("!mapsleft", Page::Unfinished),
        ("!room", Page::Rooms),
        ("!race menu", Page::Sheet(Kind::Extension)),
    ] {
        assert_eq!(Page::from_command(alias), Some(page));
    }
    for alias in [
        "!pr",
        "!r",
        "!s",
        "!b",
        "!ssj all",
        "!room accept",
        "!room private",
        "!style normal",
        "/p hurry",
        "say wr",
        "say maps",
    ] {
        assert!(Page::from_command(alias).is_none());
    }
    m.live.entitled = true;
    m.key(KeyK, None, true);
    m.insert("crpriv");
    assert_eq!(m.key(Enter, None, false), Intent::None);
    assert_eq!(m.page, Page::RoomMaps);
    assert_eq!(m.live.request.unwrap().trim(), "!roommaps");
    m.live.sheet = Some(sample(Kind::RoomMaps)?);
    let atlas = Atlas::new(1., false)?;
    let mut data = Vec::new();
    let mut draw = |m: &mut Lobby| {
        data.clear();
        m.hits.clear();
        Canvas {
            data: &mut data,
            a: &atlas,
            size: [1440., 918.],
            halo: false,
            field: None,
        }
        .pages(m);
    };
    let click = |m: &mut Lobby, action| {
        let [x, y, w, h] = m.hits.iter().find(|r| r.action == action).unwrap().bounds;
        m.pointer(x + w * 0.5, y + h * 0.5);
        m.click(MouseButton::Left)
    };
    let cmd = |s: &str| Intent::Command(Text::from(s).unwrap());
    for (scope, kind) in [
        (Scope::Solo, "solo"),
        (Scope::Party, "party"),
        (Scope::Invite, "invite"),
    ] {
        draw(&mut m);
        assert_eq!(click(&mut m, Action::Scope(scope)), Intent::None);
        assert_eq!(
            click(&mut m, Action::Choose(1)),
            cmd(&format!("!room bhop_b private {kind}"))
        );
    }
    m.live.switch_map = true;
    assert_eq!(m.key(Enter, None, false), cmd("!room map surf_a"));
    m.live.entitled = false;
    assert!(m.room("surf_a").is_err());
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
        click(&mut m, Action::Ask(Choice::Race(1))),
        ask(Choice::Race(1))
    );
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
    for kind in [Kind::Ssj, Kind::Extension, Kind::Styles, Kind::Saves] {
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
