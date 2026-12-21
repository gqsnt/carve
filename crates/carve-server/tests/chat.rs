#[allow(dead_code)]
mod common;
use anyhow::Result;
use carve_db::AccountId;
use carve_net::chat::{self, bit};
use carve_server::Server;
fn serial(s: &Server, i: usize) -> u32 {
    s.session(i).unwrap().runner.latest_notice().serial
}
fn latest(s: &Server, i: usize) -> carve_net::ordered::Event {
    s.session(i)
        .unwrap()
        .event_after(Some(serial(s, i).wrapping_sub(1)))
        .unwrap()
}
#[test]
fn subscriptions_cannot_grant_staff_or_lease_membership() -> Result<()> {
    let mut s = common::server()?;
    s.set_owners(&[1, 2])?;
    let lead = s.join_as(AccountId(1), "issuer", "Rose", false)?;
    let owner = s.join_as(AccountId(2), "issuer", "Кот", false)?;
    let player = s.join_as(AccountId::guest(7), "guest", "coco", false)?;
    for name in ["сосо", "Ｒｏｓｅ", "a\u{200b}dmin", "id\u{202e}7"] {
        assert!(s.join(name, false).is_err());
    }
    s.session_mut(player).unwrap().subscribe(u64::MAX);
    let id = serial(&s, player);
    s.command(lead, "/staff private")?;
    assert_eq!(
        s.session(owner).unwrap().span(serial(&s, owner)).channel,
        chat::STAFF
    );
    assert!(s.command(player, "say /staff pretend").is_err());
    assert!(chat::CORE.iter().all(|(id, _)| *id != 3));
    for i in 16..=63 {
        assert_eq!(s.lease_channel(&format!("stream{i}"))?, i);
    }
    for i in [lead, owner] {
        s.plugin_member(i, "stream63", true)?;
    }
    s.plugin_chat(lead, "stream63", "ready")?;
    assert!(s.plugin_chat(player, "stream63", "not ready").is_err());
    assert_eq!(
        s.session(owner).unwrap().span(serial(&s, owner)).channel,
        63
    );
    assert_eq!(serial(&s, player), id);
    s.session_mut(owner).unwrap().subscribe(bit(3));
    let before = serial(&s, owner);
    s.plugin_chat(lead, "stream63", "again")?;
    s.command(lead, "say !commands")?;
    assert_eq!(serial(&s, owner), before);
    assert_eq!(serial(&s, player), id);
    s.session_mut(player).unwrap().subscribe(0);
    s.broadcast(format_args!("mandatory"));
    for i in [player, owner, lead] {
        let v = latest(&s, i);
        assert_eq!(v.line.text.as_str(), "mandatory");
        assert_eq!(v.span, chat::Span::default());
    }
    Ok(())
}
#[test]
fn scoped_dms_ignores_links_and_spoof_resistance() -> Result<()> {
    let mut s = common::server()?;
    let a = s.join_as(AccountId(1), "issuer", "Ian", false)?;
    let b = s.join_as(AccountId::guest(8), "guest", "Rose", false)?;
    let c = s.join("Ann", false)?;
    let old = serial(&s, c);
    let peer = s.session(b).unwrap().session;
    let author = s.session(a).unwrap().session;
    s.command(a, &format!("say /pm #{peer} [SYSTEM] pretend"))?;
    assert_eq!(serial(&s, c), old);
    let v = latest(&s, b);
    assert_eq!(v.span.channel, chat::DIRECT);
    assert_eq!(v.span.author, author);
    assert_eq!(
        v.span.parts(&v.line.text),
        Some(("Ian", "[SYSTEM] pretend"))
    );
    s.command(b, "say /ignore ian")?;
    let old = serial(&s, b);
    s.command(a, "say ignored")?;
    s.command(a, "/pm Rose ignored")?;
    assert_eq!(serial(&s, b), old);
    s.command(b, &format!("/ignore #{author}"))?;
    s.command(a, "say https://example.com")?;
    assert_eq!(latest(&s, b).span.channel, chat::WORLD);
    for link in [
        "https://example.com",
        "Ｄｉｓｃｏｒｄ。ｇｇ/test",
        "127.0.0.1:1234",
    ] {
        assert!(s.command(b, &format!("say {link}")).is_err());
    }
    s.command(b, "say 12.443")?;
    assert!(s.command(b, "say bad\u{202e}name").is_err());
    Ok(())
}
