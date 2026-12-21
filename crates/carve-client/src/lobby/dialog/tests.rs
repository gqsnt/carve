use super::*;
use crate::{
    lobby::Directory,
    options::{Options, Page},
};
use anyhow::{Context, Result};
use carve_net::{
    NetError, RejectReason,
    browse::{Place, Status},
};
use winit::{event::MouseButton, keyboard::KeyCode::*};

fn menu() -> Result<Lobby> {
    Ok(Lobby::new(
        Options::parse(vec![
            "--no-config".into(),
            "--no-cfg".into(),
            "--no-game".into(),
        ])?
        .context("options")?,
    ))
}

#[test]
fn active_lobby_and_solo_fold_consent_and_preserve_the_pause_page() -> Result<()> {
    let mut m = menu()?;
    let link = Link::parse("carve://v1/watch/127.0.0.1:2345/1")?;
    let addr = link.address.literal().context("address")?;
    let pin = carve_net::auth::ServerKey::generate()?.public();
    m.options.profile.remember_hub(addr, pin)?;
    assert_eq!(m.invitation(link, false), Intent::None);
    assert!(matches!(
        m.dialog,
        Some(SystemDialog::Invite {
            known: false,
            active: false,
            ..
        })
    ));
    m.key(Escape, None, false);
    m.options
        .profile
        .data
        .pinned_hubs
        .insert(addr, vec![carve_sim::manifest::hex(pin)]);
    assert_eq!(m.invitation(link, false), Intent::Link(link));
    let neighbor = Link::parse("carve://v1/connect/127.0.0.1:2346")?;
    assert_eq!(m.invitation(neighbor, false), Intent::None);
    m.key(Escape, None, false);
    m.live.current_hub = true;
    m.open(Page::HubMaps);
    assert_eq!(m.invitation(link, false), Intent::None);
    assert!(matches!(
        m.dialog,
        Some(SystemDialog::Invite {
            known: true,
            active: true,
            solo: false,
            ..
        })
    ));
    assert_eq!(m.key(Escape, None, false), Intent::None);
    assert_eq!(m.page, Page::HubMaps);
    m.live.map = Some(Text::from("surf_test")?);
    m.live.status = Some(Status {
        is_vip: true,
        place: Place::Solo,
    });
    m.open(Page::Ranks);
    m.selected = 2;
    m.invitation(link, false);
    assert!(matches!(
        m.dialog,
        Some(SystemDialog::Invite { solo: true, .. })
    ));
    assert_eq!(m.key(Escape, None, false), Intent::None);
    assert_eq!((m.page, m.selected), (Page::Ranks, 2));
    m.invitation(link, true);
    assert_eq!(m.key(Enter, None, false), Intent::Link(link));
    assert!(m.dialog.is_none());
    Ok(())
}

#[test]
fn cold_and_transfer_cancel_are_single_shot_until_readiness() -> Result<()> {
    let mut m = menu()?;
    for scope in [LoadScope::ColdConnect, LoadScope::Transfer] {
        assert_eq!(m.directory, Directory::Hubs);
        m.loading(scope, "course".into());
        assert_eq!(m.key(Enter, None, false), Intent::None);
        assert_eq!(m.key(Escape, None, false), Intent::CancelLoad(scope));
        assert_eq!(m.key(Escape, None, false), Intent::None);
        assert!(!m.progress(Progress::default(), true, Instant::now()));
        m.failure(LoadFailure::Cancelled);
        assert!(m.dialog.is_none());
    }
    m.loading(LoadScope::Transfer, "course".into());
    assert!(m.progress(Progress::default(), true, Instant::now()));
    assert!(!m.progress(Progress::default(), false, Instant::now()));
    assert_eq!(m.key(Escape, None, false), Intent::None);
    assert_eq!(m.click(MouseButton::Back), Intent::None);
    assert!(matches!(
        m.dialog,
        Some(SystemDialog::Loading {
            committing: true,
            ..
        })
    ));
    Ok(())
}

#[test]
fn map_issue_traps_all_input_details_match_copy_and_retry_rescans() -> Result<()> {
    let mut m = menu()?;
    let dir = crate::test_level::directory()?;
    m.options.maps_dir = dir.clone();
    m.open(Page::Maps);
    m.insert("surf");
    for collision in [false, true] {
        m.load_error(
            MapIssue {
                mismatch: collision,
                map: "surf_test".into(),
                expected: "ab".repeat(32),
                supplement: collision.then(|| "cd".repeat(32)),
                searched: vec!["maps".into(), "long".repeat(80)],
            }
            .into(),
        );
        assert!(!m.editing());
        m.insert("extra");
        m.scroll(-1.);
        m.pointer(1., 1.);
        assert_eq!(m.hover, None);
        m.key(Tab, None, false);
        assert_eq!(m.search.as_str(), "surf");
        assert_eq!(m.page, Page::Maps);
        assert_eq!(m.action(Action::Open(Page::Home)), Intent::None);
        assert_eq!(m.page, Page::Maps);
        assert!(matches!(&m.dialog, Some(SystemDialog::MapIssue(d)) if !d.expanded));
        m.action(Action::Details);
        let Some(SystemDialog::MapIssue(d)) = &m.dialog else {
            anyhow::bail!("missing map issue")
        };
        assert!(d.expanded && d.technical.contains(&"ab".repeat(32)));
        assert_eq!(d.technical.contains("Collision SHA-256"), collision);
        assert_eq!(d.technical.contains(&"cd".repeat(32)), collision);
        assert!(d.technical.ends_with(&"long".repeat(80)));
        std::fs::write(dir.join("surf_test.bsp"), [])?;
        assert_eq!(m.key(Enter, None, false), Intent::Retry);
        assert!(m.dialog.is_none());
        assert_eq!(m.map(0).context("rescan")?.name, "surf_test");
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn error_retry_matrix_uses_reason_not_untrusted_text() -> Result<()> {
    use LoadFailure::*;
    let mut m = menu()?;
    for (reason, failure) in [
        (RejectReason::Banned, Banned("test reason".into())),
        (RejectReason::AuthExpired, AuthExpired),
        (RejectReason::RateLimited, RateLimited),
        (RejectReason::ServerFull, ServerFull),
        (RejectReason::UpgradeRequired, ProtocolMismatch),
        (RejectReason::HubIdentityMismatch, IdentityMismatch),
    ] {
        let e = anyhow::Error::new(NetError::Rejected {
            reason,
            text: Text::from("test reason")?,
        })
        .context("connection");
        assert_eq!(LoadFailure::classify(&e), failure);
    }
    for failure in [
        Unreachable,
        AuthExpired,
        RateLimited,
        ServerFull,
        Retryable("timeout".into()),
    ] {
        m.failure(failure);
        assert_eq!(m.key(Enter, None, false), Intent::Retry);
    }
    for failure in [
        Banned("test reason".into()),
        ProtocolMismatch,
        IdentityMismatch,
        UnsignedOffer,
        Fatal("bad map".into()),
    ] {
        assert!(!failure.retryable());
        m.failure(failure);
        assert_eq!(m.key(Enter, None, false), Intent::None);
        assert!(m.dialog.is_none());
    }
    m.failure(Cancelled);
    assert!(m.dialog.is_none());
    for name in ["!cp", "!style", "!ghost"] {
        let page = Page::from_command(name).context("tool")?;
        m.live.map = Some(Text::from("course")?);
        m.open(page);
        assert!(m.tool().is_some());
        m.key(Tab, None, false);
        assert_eq!(m.page, page);
    }
    Ok(())
}

#[test]
fn replacement_and_withdrawal_cannot_leave_a_sticky_transfer() -> Result<()> {
    use carve_net::world::Destination;
    let mut m = menu()?;
    let a = Destination {
        serial: 1,
        world_epoch: 9,
    };
    let b = Destination { serial: 2, ..a };
    assert!(m.bind_transfer(a, "first"));
    m.progress(Progress::default(), true, Instant::now());
    assert!(m.bind_transfer(b, "replacement"));
    assert!(
        matches!(&m.dialog, Some(SystemDialog::Loading { label, committing: false, .. }) if label == "replacement")
    );
    assert_eq!(
        m.key(Escape, None, false),
        Intent::CancelLoad(LoadScope::Transfer)
    );
    assert!(m.dismiss_transfer());
    assert!(m.dialog.is_none());
    m.bind_transfer(b, "replacement");
    m.key(Escape, None, false);
    assert!(m.bind_transfer(b, "replacement"));
    m.progress(Progress::default(), true, Instant::now());
    assert!(matches!(
        m.dialog,
        Some(SystemDialog::Loading {
            committing: true,
            cancelling: false,
            ..
        })
    ));
    Ok(())
}

#[test]
fn link_copy_bound_to_click_and_numeric_hub_reply() -> Result<()> {
    use crate::link::Share;
    use carve_net::{Line, NoticeTone, ordered::Event};
    let mut m = menu()?;
    let request = ShareRequest {
        address: "[::1]:4000".parse()?,
        world: 4,
        tick: Some(72),
        prefix: "Record link watch 7 #".into(),
        sent: Instant::now(),
        seen: None,
    };
    let mut reply = Event {
        tone: NoticeTone::Reply,
        span: Default::default(),
        line: Line {
            id: 15,
            text: Text::from("Record link watch 7 #2147483648")?,
        },
    };
    assert_eq!(
        request.resolve(&reply).context("id")?.to_string(),
        "carve://v1/record/[::1]:4000/2147483648/72"
    );
    reply.tone = NoticeTone::Plain;
    assert!(request.resolve(&reply).is_none());
    reply.tone = NoticeTone::Reply;
    for invalid in [
        "watch 8 #2",
        "finish 7 #5",
        "watch 7 #0",
        "watch 7 #-1",
        "watch 7 #8/9",
        "watch 7 #2?cmd",
        "watch 7 #9223372036854775808",
    ] {
        reply.line.text = Text::from(format!("Record link {invalid}").as_str())
            .ok()
            .context("test line")?;
        assert!(request.resolve(&reply).is_none(), "{invalid}");
    }
    for choice in [
        Share::Watch { epoch: 7, tick: 72 },
        Share::Finish(4),
        Share::Row {
            generation: 10,
            index: 3,
        },
    ] {
        assert_eq!(m.action(Action::CopyLink(choice)), Intent::CopyLink(choice));
    }
    Ok(())
}
