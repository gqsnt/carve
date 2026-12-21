//! Native frame and contrast checks. Network, tool and board data are
//! illustrative fixtures. The map, materials, fonts and UI are production.
use super::*;
use crate::{
    config::{Endpoint, Sight, Tint},
    interface::ClientModal,
};
use carve_net::{
    Reply, ServerInfo, Text,
    browse::{self, Catalog, Map, Place, Records, Row, Status},
    tools::{Checkpoint, Ghost},
    world::{DirectoryRow, DirectoryState, HubSummary, flags},
};

impl Frame<'_> {
    pub(super) fn ink_menu(&self, hud: &mut Hud, menu: &mut Lobby, tag: &str) -> Result<f64> {
        self.boot(hud, menu, tag)?;
        let t = &self.target;
        let normal = t.pixels(self.gpu)?;
        hud.plate(self.gpu);
        self.gpu
            .wait(hud.submit_menu(self.gpu, &t.color, &t.depth)?)?;
        hud.check_ink(tag, &normal, &t.pixels(self.gpu)?)
    }

    pub(super) fn ink(&self, play: &mut Play, tag: &str, menu: Option<&mut Lobby>) -> Result<f64> {
        self.capture(play, tag, menu)?;
        let t = &self.target;
        let normal = t.pixels(self.gpu)?;
        play.hud.plate(self.gpu);
        self.gpu
            .wait(play.submit_prepared(self.gpu, &t.color, &t.depth, None)?)?;
        play.hud.check_ink(tag, &normal, &t.pixels(self.gpu)?)
    }
}

fn directory_preview(o: &mut Options) -> Result<()> {
    o.profile.update(|cfg| {
        cfg.favorites.clear();
        cfg.recent.clear();
        for (port, name) in [
            (27990, "Carve Surf EU"),
            (27991, "Carve Bhop EU"),
            (27992, "Local test hub"),
        ] {
            cfg.favorites.push(Endpoint {
                address: ([127, 0, 0, 1], port).into(),
                name: name.into(),
            });
        }
        Ok(())
    })
}

fn workspace(m: &mut Lobby, place: Place, is_vip: bool) -> Result<()> {
    let mut hub = HubSummary {
        landing: 1,
        total: 94,
        ..Default::default()
    };
    for (channel_id, label, map, players, tier) in [
        (1, "Beginner", "surf_me", 53, 1),
        (2, "Intermediate", "surf_4am", 29, 3),
        (3, "Expert", "surf_lt_omnific", 12, 6),
    ] {
        hub.worlds.push(DirectoryRow {
            channel_id,
            epoch: u32::from(channel_id),
            state: DirectoryState::Active,
            flags: flags::CHANNEL,
            players,
            capacity: 128,
            tier: Some(tier),
            label: label.try_into()?,
            map: Some(Text::from(map)?),
        });
    }
    let live = &mut m.live;
    live.map = match place {
        Place::Lobby => None,
        Place::Solo => Some(Text::from("surf_me")?),
        Place::Channel(_) => Some(Text::from("surf_me")?),
    };
    live.name = Text::from("Carve Surf EU")?;
    live.network = true;
    live.online = hub.total;
    live.status = Some(Status { is_vip, place });
    live.directory(
        if let Place::Channel(id) = place {
            id.into()
        } else {
            0
        },
        Some(&hub),
    );
    m.open(Page::Home);
    Ok(())
}

pub(super) fn catalog(m: &mut Lobby) -> Result<()> {
    let mut catalog = Catalog {
        total: 72,
        page: 1,
        board_label: "Main · Normal".try_into()?,
        ..Default::default()
    };
    for (i, name) in [
        "surf_me",
        "surf_aircontrol",
        "surf_and_destroy",
        "surf_beginner",
        "surf_boreas",
        "surf_classic",
        "surf_dusk",
        "surf_easy",
        "surf_fruits",
        "surf_gradient",
        "surf_horizon",
        "surf_kitsune",
        "surf_lore",
        "surf_mesa",
        "surf_nightmare",
        "surf_oasis",
        "surf_prelude",
        "surf_royal",
        "surf_summer",
        "surf_tundra",
        "surf_utopia",
        "surf_wonderland",
        "surf_x",
        "surf_year3000",
    ]
    .into_iter()
    .enumerate()
    {
        let wr = 35_400_000_000 + i as u64 * 4_800_000_000;
        catalog.rows.push(Map {
            map: Text::from(name)?,
            tier: Some(1 + (i % 2) as u8),
            stages: [0, 7, 5][i % 3],
            bonuses: (i % 4) as u16,
            pr_ns: (i % 3 == 0).then_some(wr + 1_620_000_000),
            wr_ns: (i % 4 != 3).then_some(wr),
            running_channel: (i == 0).then_some(1),
            eligible_in_current_channel: true,
            unavailable: false,
        });
    }
    m.browse.catalog = Some(Box::new(catalog));
    m.browse.channel = Some(1);
    m.open(Page::HubMaps);
    Ok(())
}

fn board(m: &mut Lobby) -> Result<()> {
    let map = m.browse.catalog.as_ref().context("catalog")?.rows[0];
    let mut records = Records {
        generation: 15,
        map,
        available_styles: 3,
        total: 5001,
        page: 6,
        pages: 501,
        group_cutoffs: browse::cutoffs(5001),
        highlight_rank: Some(51),
        pr_rank: Some(54),
        ..Default::default()
    };
    for (i, player) in [
        "Lumen", "Rye", "Yuki", "Kai", "Meridian", "Rook", "Tide", "André", "Mai", "Quinn",
    ]
    .into_iter()
    .enumerate()
    {
        let rank = 51 + i as u32;
        let diff_ns = 1_500_000_000 + i as u64 * 40_000_000;
        records.rows.push(Row {
            rank,
            group: browse::group(records.group_cutoffs, rank),
            player: player.try_into()?,
            elapsed_ns: map.wr_ns.context("WR")? + diff_ns,
            diff_ns,
            is_pr: rank == 54,
            record_token: u64::from(rank),
            ..Default::default()
        });
    }
    m.browse.records = Some(Box::new(records));
    m.open(Page::Ranks);
    Ok(())
}

fn tools(m: &mut Lobby) -> Result<()> {
    let t = &mut m.live.tools;
    t.finish = Some((23, 36_940_000_000));
    t.saved = [
        Some(37_020_000_000),
        Some(37_611_000_000),
        Some(38_241_000_000),
    ];
    for (i, (label, player, ms, record_token)) in [
        ("WR", "Nova", 35400, 1),
        ("PR", "Kai", 37020, 54),
        ("G1", "Lumen", 36900, 51),
        ("#56", "Rook", 37100, 56),
        ("s2", "Kai", 37611, 0),
        ("G3", "Ezra", 41215, 751),
    ]
    .into_iter()
    .enumerate()
    {
        t.active[i] = Some(Ghost {
            label: label.try_into()?,
            player: player.try_into()?,
            elapsed_ns: ms * 1_000_000,
            record_token,
        });
    }
    for i in 1..=15 {
        t.checkpoints.push(Checkpoint {
            stage: (i - 1) / 3 + 1,
            speed: 360 + u32::from(i) * 134,
            elapsed_ns: u64::from(i) * 2_004_000_000,
        });
    }
    t.selected = 12;
    Ok(())
}

fn chat(p: &mut Play, f: &Frame<'_>) -> Result<f64> {
    use carve_net::{SessionId, chat};
    for (i, (name, channel, body)) in [
        ("Kai", chat::WORLD, "Anyone trying the bonus?"),
        ("André", chat::DIRECT, "Just finished a clean run."),
        ("Rowan", chat::HUB, "Which channel are you on?"),
        ("Nova", chat::WORLD, "I'm still learning the last jump."),
        ("Marin", chat::DIRECT, "Nice time!"),
        ("Sol", chat::HUB, "Anyone up for a race?"),
        ("River", chat::WORLD, "I'm in."),
        ("Ezra", chat::WORLD, "Waiting for one more."),
    ]
    .into_iter()
    .enumerate()
    {
        p.ui.tagged(
            &format!("{name}{}{body}", chat::SEPARATOR),
            chat::Span {
                author: SessionId(120 + i as u32),
                name_len: name.len() as u8,
                channel,
            },
        );
    }
    p.ui.open(&mut p.game, ClientModal::Chat);
    p.ui.text.insert("One more run?");
    let mut min = f.ink(p, "chat", None)?;
    p.ui.chat.filters_open = true;
    min = min.min(f.ink(p, "filters", None)?);
    p.ui.open(&mut p.game, ClientModal::Console);
    p.ui.message("Saved location 12");
    p.ui.text.insert("!s");
    Ok(min.min(f.ink(p, "console", None)?))
}

#[test]
#[ignore = "Native Vulkan gallery with local materials and paired text readback"]
fn wave2_shell_gallery() -> Result<()> {
    let (gpu, out) = setup()?;
    let size = [1920, 1080];
    let f = Frame {
        gpu: &gpu,
        target: Target::new(&gpu, size[0], size[1])?,
        out,
        size,
    };
    let mut o = outfit("shell", "surf_me", true)?;
    let mut p = stage(o.clone(), &gpu, &f.target)?;
    p.ui.update(&p.game, Duration::ZERO);
    o.path = None;
    o.maps_dir = std::env::var("MAPS")?.into();
    directory_preview(&mut o)?;
    let mut m = Lobby::new(o);
    m.open(Page::Home);
    for (i, e) in m.endpoints().to_vec().into_iter().take(2).enumerate() {
        m.replies.push(Reply {
            address: e.address,
            ping: Duration::from_millis(12 + i as u64 * 8),
            info: ServerInfo {
                name: e.name.as_str().try_into().ok().context("fixture name")?,
                map: Text::from(if i == 0 { "surf_me" } else { "bhop_lego2" })?,
                identity: Default::default(),
                physics: if i == 0 {
                    p.game.physics
                } else {
                    carve_sim::Mode::Bhop.physics()
                },
                mode: if i == 0 {
                    carve_sim::Mode::Surf
                } else {
                    carve_sim::Mode::Bhop
                },
                players: if i == 0 { 94 } else { 37 },
                capacity: 500,
                features: 0,
            },
        });
    }
    m.pending = false;
    let mut hud = Hud::menu(&gpu, Target::FORMAT, size)?;
    let mut min = f.ink_menu(&mut hud, &mut m, "hubs")?;
    workspace(&mut m, Place::Lobby, false)?;
    min = min.min(f.ink_menu(&mut hud, &mut m, "lobby")?);
    m.overlay(&mut p, Page::Home);
    for (tag, place, vip) in [
        ("solo", Place::Solo, true),
        ("channels", Place::Channel(1), false),
    ] {
        workspace(&mut m, place, vip)?;
        min = min.min(f.ink(&mut p, tag, Some(&mut m))?);
    }
    workspace(&mut m, Place::Channel(1), true)?;
    tools(&mut m)?;
    catalog(&mut m)?;
    min = min.min(f.ink(&mut p, "catalog", Some(&mut m))?);
    board(&mut m)?;
    min = min.min(f.ink(&mut p, "records", Some(&mut m))?);
    {
        let r = m.browse.records.as_mut().context("board")?;
        r.map = m.browse.catalog.as_ref().context("catalog")?.rows[7];
        r.bonus_tracks.extend(1..=r.map.bonuses);
        r.can_nominate = true;
        r.total = 0;
        r.page = 1;
        r.pages = 1;
        r.rows.clear();
        r.highlight_rank = None;
        r.group_cutoffs = [0; 6];
        r.pr_rank = None;
    }
    min = min.min(f.ink(&mut p, "empty", Some(&mut m))?);
    for (page, tag) in [
        (Page::Ghosts, "ghosts"),
        (Page::Practice, "checkpoints"),
        (Page::Sheet(carve_net::menu::Kind::Styles), "styles"),
    ] {
        m.open(page);
        min = min.min(f.ink(&mut p, tag, Some(&mut m))?);
    }
    m.live.tools.saved[2] = None;
    m.open(Page::Ghosts);
    min = min.min(f.ink(&mut p, "save", Some(&mut m))?);
    m.live.network = false;
    m.live.status = None;
    m.live.directory(0, None);
    m.open(Page::Sheet(carve_net::menu::Kind::Styles));
    min = min.min(f.ink(&mut p, "local-styles", Some(&mut m))?);
    m.open(Page::Maps);
    for (i, r) in m.metadata.iter_mut().enumerate() {
        if i % 4 != 3 {
            r.tier = Some(1 + (i % 6) as u8);
            r.stages = Some((i % 3) as u16 * 3);
            r.bonuses = (i % 2) as u16;
            r.pr_ns = (i % 3 == 0).then_some(40_934_000_000 + i as u64 * 1_050_000_000);
        }
    }
    min = min.min(f.ink(&mut p, "local", Some(&mut m))?);
    m.options.profile.update(|cfg| {
        let r = &mut cfg.hud.options.reticle;
        r.style = Sight::Both;
        r.color = Tint::Mint;
        r.size = 10;
        r.gap = 5;
        Ok(())
    })?;
    for section in Section::ALL {
        m.open(if section == Section::Binds {
            Page::Binds
        } else {
            Page::Settings
        });
        m.section = section;
        min = min.min(f.ink(&mut p, &section.label().to_ascii_lowercase(), Some(&mut m))?);
    }
    m.palette(false);
    min = min.min(f.ink(&mut p, "palette", Some(&mut m))?);
    p.ui.open(&mut p.game, ClientModal::Play);
    super::super::feel::setup_card(&mut p)?;
    p.game.view.hud.wr_ns = Some(62_341_000_000);
    p.game.view.hud.pr_ns = Some(65_880_000_000);
    p.game.motion.snap(&p.game.view);
    p.game.controls.preview_scores(true);
    min = min.min(f.ink(&mut p, "scores", None)?);
    p.game.controls.preview_scores(false);
    min = min.min(chat(&mut p, &f)?);
    gpu.check()?;
    ensure!(
        gpu.errors() == 0 && min >= 4.5,
        "errors={} contrast={min}",
        gpu.errors()
    );
    Ok(())
}
