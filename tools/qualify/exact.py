"""Portable exact checks and deliberately broken controls."""
from pathlib import Path
import os
import re
import sqlite3
import sys
import tempfile

import closures
from evidence import (ROOT, SCRATCH, CASES, Invalid, clean, need, oracle_guard, valid,
                      reconciliation, sha)


def test(r, binary, name, minimum=1, ignored=False):
    args = [binary, name, "--test-threads=1", "--nocapture"]
    if ignored:
        args.append("--ignored")
    text = r.execute(args)
    match = re.search(r"test result: ok\. (\d+) passed; 0 failed", text)
    need(match and int(match[1]) >= minimum, "missing tests: " + name)
    return text


def floors_loc():
    names = {"floor_" + s for s in ("present", "hub", "udp", "cvmap", "fsync")}
    files = [*ROOT.glob("crates/**/floor_*.rs"), *ROOT.glob("tools/qualify/floor_*.py")]
    sizes = {f.stem: sum(bool(s.strip()) for s in f.read_text().splitlines()) for f in files}
    need(sizes.keys() == names and len(files) == 5 and max(sizes.values()) < 150, "floor LOC")
    return sizes


def exact(r):
    sim = r.compile("sim", "lib")
    golden = r.compile("sim", "test", "golden")
    shipped = r.compile("sim", "test", "shipped")
    inputs = r.compile("server", "test", "dedicated")
    session = r.compile("plugins", "test", "session")
    events = r.compile("server", "test", "events")
    lab = r.compile("lab")
    client = r.compile("client", "lib")
    r.execute(["cargo", "check", "--locked", "--target", "wasm32-unknown-unknown",
               "-p", "carve-ext-abi", "-p", "carve-extensions"])
    # Inject into this test process only. No FP register access in shipping code.
    with tempfile.TemporaryDirectory(dir=SCRATCH) as tmp:
        libs = {}
        for mask in ("8000", "0040", "2000", "4000", "6000"):
            path = Path(tmp) / (mask + ".so")
            cpp = ("#include <xmmintrin.h>\n__attribute__((constructor)) void change()"
                   "{_mm_setcsr(_mm_getcsr()|0x" + mask + ");}\n")
            r.execute(["g++", "-shared", "-fPIC", "-x", "c++", "-", "-o", path], stdin=cpp.encode())
            libs[mask] = str(path)
        r.begin()
        for mask, path in libs.items():
            r.execute([lab, "--help"], env=dict(os.environ, LD_PRELOAD=path), ok=(1,))
            need("FP environment" in r.trace["commands"][-1]["stderr"], "FP mask " + mask)
        r.metrics["rejected_mxcsr"] = list(libs)
    r.measured("FP")
    r.metrics["probes_loc"] = floors_loc()
    r.metrics["closures"] = {}
    for triple in closures.TRIPLES:
        status = r.execute([sys.executable, "tools/qualify/closures.py", "--target", triple])
        need(len(status.splitlines()) == len(closures.PROFILES), "incomplete closure check")
        r.metrics["closures"][triple] = len(status.splitlines())
    r.measured("closures")
    samples = test(r, sim, "torture_three_rates")
    hashes = re.findall(r"torture \w+ ([a-f0-9]{64}) features=\[(?:true, ){9}true\] allocations=0", samples)
    need(len(hashes) == 3, "missing torture interaction")
    test(r, sim, "reconciliation_checks_signed_zero")
    test(r, sim, "archived_lanes")
    test(r, golden, "version_one_traces")
    test(r, golden, "version_two_traces")
    production = test(r, shipped, "shipped_", 2)
    hashes_by_profile = dict(re.findall(
        r"(css_\w+_v2) shipped SHA-256=([a-f0-9]{64}) allocations=0", production))
    need(hashes_by_profile.keys() == {"css_surf_v2", "css_bhop_v2"}, "shipped movement fixtures")
    r.metrics["shipped"] = hashes_by_profile
    test(r, inputs, "golden_cin_wr_regression")
    report = test(r, session, "modules_control_commands_capture_and_mode_hooks")
    need("extension_dispatch_count=0" in report, "dispatch")
    test(r, events, "event_tick_allocation_gate")
    test(r, events, "zero_default_dispatch_and_allocation_free_views")
    test(r, events, "map_sheets_search_page_and_publish_without_allocating")
    wav = test(r, client, "synthesized_wav_and_rollback_are_sample_exact")
    test(r, client, "movement_and_mix_no_steady_allocations")
    r.metrics.update(torture=hashes, sim_allocs=0, world_allocs=0, mixer_allocs=0, disabled_dispatch=0,
                     wav=re.search(r"WAV SHA-256=(\w+) rollback=sample-exact", wav)[1])
    r.measured("tests", "allocations", "goldens")
    r.witness.update(completeness=True, perturbation=len(libs) == 5)


def oracle(r):
    """Source SDK / shared-clip, options off. CssAxial adds the axial rebound adapter."""
    lab = r.compile("lab")
    unit = r.compile("lab", "lib")
    examples = [r.compile("sim", "example", "oracle", f) for f in [None, "sdk-fixtures"]]
    r.execute([sys.executable, "tools/oracle/build.py"])
    r.trace["sdk_adapter"] = {p.name: sha(p) for p in (SCRATCH / "oracle").glob("reference*") if p.is_file()}
    r.begin()
    scope = "Source SDK / shared-clip (SlideRule::Shared, options off)"
    suites = ("Shared", "SurfaceJump", "CssBody", "CssPlanes", "CssAxial")
    r.metrics.update(cpp_scope=scope, cpp=[], perturbations=[])
    for i, path in enumerate(examples):
        out = r.execute([path, "90000"])
        need(scope in out and "jump_align=false bunnyhop_cap=None autobhop=false ramp_fix=false" in out,
             "wrong SDK scope")
        # Two contact rules at every tick rate. Equal totals alone could mask a skipped suite.
        for suite in suites:
            for dt in ("0.015", "0.01", "0.0078125"):
                need(out.count(f"dt={dt} fixture={suite} ") == 2, f"SDK coverage {suite} dt={dt}")
        need(out.endswith("compared 1080000 shared and 960000 CS:S body cases, "
                          "2040000 exact, 0 exact mismatches, 0 failures\n"), "SDK bitwise parity")
        need(f"Intel SDK arithmetic: {str(bool(i)).lower()}" in out, "wrong fixture")
        r.metrics["cpp"].append(2040000)
        # A single changed position inside the old epsilon must fail the same comparator.
        bad = r.execute([path, "9", "--inject-perturbation"], ok=(1,))
        need("negative control: injected 1e-6 into position.z" in bad and
             bad.endswith("compared 108 shared and 96 CS:S body cases, "
                          "203 exact, 1 exact mismatches, 0 failures\n") and
             "C++ differential failed" in r.trace["commands"][-1]["stderr"],
             "SDK perturbation did not fail solely on exactness")
        r.metrics["perturbations"].append(bad.splitlines()[-1])
    r.measured("cpp")
    demos = sorted((SCRATCH / "ref_demos").glob("*.dem"))
    maps = os.environ["MAPS"]
    text = r.execute([lab, "demo-verify", maps, *demos], env=dict(os.environ, CARVE_TRACE_DEMO="1"))
    need(len(demos) >= 3 and text.count("gate=PASS") >= 10 and "gate=FAIL" not in text, "demo calibration")
    r.metrics.update(clips=len(demos), continuous=text.count("gate=PASS"))
    r.measured("demo")
    test(r, unit, "verify::official", 3)
    test(r, unit, "both_binary_dialects_compare_each_channel_and_time")
    diagnostic = []
    for clip in demos:
        out = r.execute([lab, "wr-verify", clip, "--diagnose", "--maps", maps],
                        env=dict(os.environ, CARVE_GAME=os.environ["CSS"]), ok=(0, 1))
        m = re.search(r"trajectory fields=(\d+) failed=(\d+) gate=(\w+)", out)
        need(m and int(m[1]) > 0 and (m[3] == "PASS") == (int(m[2]) == 0) ==
             (r.trace["commands"][-1]["code"] == 0), "diagnostic gate did not bind exit status")
        diagnostic.append(dict(fields=int(m[1]), failed=int(m[2]), gate=m[3],
                               finishes=re.search(r"finishes=(\[.*?\]) ns", out)[1]))
    r.metrics.update(unbroken_diagnostic=diagnostic, human_official="OWNER_DEFERRED")
    r.measured("trajectory")
    r.witness.update(completeness=True, perturbation=examples[0] != examples[1] and
                     len(r.metrics["perturbations"]) == 2)


def controls(r):
    units = {name: r.compile(name, "lib") for name in ("sim", "lab", "client")}
    units["server"] = r.compile("server", "test", "runtime", "test-support")
    r.begin()
    results = {}

    def reject(key, target, fn):
        try:
            fn()
        except Invalid as exc:
            need(target in str(exc), f"{key} failed for wrong reason {exc}")
            results[key] = str(exc)
        else:
            raise Invalid(key + " accepted")

    # Exercise the actual pre-publication gates with one fault at a time.
    for case, sensor, mode in [("render", "TIMESTAMP_QUERY", "RTX 2060 SUPER"),
                               ("load", "getsockopt", "LOCAL FUNCTIONAL"),
                               ("plateau", "smaps_rollup", "LOCAL")]:
        sensors = dict.fromkeys(["release_profile", *CASES[case][2]], True)
        both = dict(completeness=True, perturbation=True)
        valid(case, sensors, both, 0, mode)
        reject("steal", "steal", lambda: valid(case, sensors, both, 2.01, mode))
        reject("mode", "external", lambda: valid("plateau", dict(sensors, **dict.fromkeys(
            CASES["plateau"][2], True)), both, 0, "VPS"))
        reject("witness", "perturbation", lambda: valid(case, sensors, dict(both, perturbation=False), 0, mode))
        reject("profile", "release_profile", lambda: valid(case, dict(sensors, release_profile=False), both, 0, mode))
        del sensors[sensor]
        reject(sensor, sensor, lambda: valid(case, sensors, both, 0, mode))
    with tempfile.NamedTemporaryFile(dir=ROOT, prefix="qualification-dirty-"):
        reject("dirty", "dirty checkout", clean)
    clean()
    fixture = dict(tracked={"adapter": "digest"}, local={"clip": "sha"})
    oracle_guard(fixture, fixture, [])
    reject("protected", "protected", lambda: oracle_guard(fixture, fixture, ["carve-oracles/sentinel"]))
    reject("reduction", "fewer", lambda: oracle_guard(fixture, dict(fixture, local={}), []))
    for label, unit, name in [
        ("trajectory", "lab", "planted_999_rejected"),
        ("black", "client", "planted_opaque_black"),
        ("allocation", "sim", "planted_step_allocation"),
        ("delay", "server", "planted_delay_counts")]:
        text = test(r, units[unit], name)
        results[label] = re.search("NEGATIVE " + label + r" INVALID [^\n]+", text)[0]
    with tempfile.TemporaryDirectory(dir=SCRATCH) as tmp:
        db = Path(tmp) / "probe.sqlite"
        writer = sqlite3.connect(db)
        writer.execute("create table finish (id integer primary key)")
        writer.execute("insert into finish values (1)")
        writer.commit()
        writer.close()
        reader = sqlite3.connect(db)
        rows = reader.execute("select count(*) from finish").fetchone()[0]
        reader.close()
        reconciliation(100, 100, 0, 1, rows, 0, True)
        reject("dropped", "finish mismatch", lambda: reconciliation(100, 100, 0, 2, rows, 0, True))
        reject("unpaced", "unpaced", lambda: reconciliation(100, 100, 0, 1, rows, 0, False))
        reject("lag", "late", lambda: reconciliation(100, 100, 0, 1, rows, 1001, True))
    r.metrics.update(negative=results, groups=8)
    r.measured("negative_controls")
    r.witness.update(completeness=True, perturbation=True)


def storage(r):
    """Run inside a fresh pg-cluster.sh. Cross-DB checks read from new connections."""
    schema = r.compile("db", "test", "schema", "postgres")
    admission = r.compile("server", "test", "dedicated", "postgres")
    archive = r.compile("server", "test", "archive", "postgres")
    auth = r.compile("net", "lib")
    client = r.compile("client", "lib")
    r.compile("lab", features="postgres")
    r.begin()
    version = r.execute(["psql", "-XAtc", "SHOW server_version_num"]).strip()
    need(180000 <= int(version) < 190000, "PostgreSQL 18 required")
    r.metrics["postgres_version"] = version
    test(r, auth, "exact_key_selection_rotation_and_issuer_scoped_revocation")
    test(r, auth, "credentials_and_challenge")
    test(r, client, "link::tests", 2)
    test(r, client, "retired_hud_fields_are_ignored_and_owner_profile_loads")
    test(r, client, "only_a_known_favorite_can_skip_link_consent_in_lobby")
    rejected = test(r, schema, "rejects_pre_v9_and_foreign_databases_without_mutation")
    hashes = re.findall(r"v([1-8]) refused unchanged ([0-9a-f]{64})", rejected)
    need([v for v, _ in hashes] == list("12345678"), "missing unchanged SQLite archives")
    shape = test(r, schema, "sqlite_baseline_matches_installed_legacy_and_owner_copy")
    layouts = re.findall(r"([A-Za-z0-9_]+) v11 shape ([0-9a-f]{64})", shape)
    layouts += re.findall(r"([A-Za-z0-9_]+) v(?:9|10) [0-9a-f]{64} → v11 ([0-9a-f]{64})", shape)
    need([label for label, _ in layouts[:3]] == ["fresh", "installed", "embedded"] and
         len({d for _, d in layouts}) == 1, "SQLite v11 shape")
    test(r, schema, "sqlite_v10_failure_is_atomic_and_v11_requires_publication_guards")
    test(r, schema, "sqlite_interrupted_migration_and_backfill")
    test(r, schema, "sqlite_backup_includes_committed_wal")
    r.metrics.update(uri_fuzz=8192, sqlite_rejections=dict(hashes), sqlite_layouts=dict(layouts))
    migrations = []
    incidents = []
    proofs = []
    for backend in ("sqlite", "postgres"):
        ignored = backend == "postgres"
        report = test(r, schema, backend + "_conformance", ignored=ignored)
        if ignored:
            ddl = re.findall(r"PostgreSQL v([056789]|10) → v11 full pg_dump DDL SHA-256 ([0-9a-f]{64})", report)
            need([v for v, _ in ddl] == ["0", "5", "6", "7", "8", "9", "10"] and len({d for _, d in ddl}) == 1,
                 "PostgreSQL v11 shape")
            r.metrics["postgres_layouts"] = dict(ddl)
        for v in ((6, 7, 8, 9, 10) if ignored else (9, 10)):
            found = re.search(rf"schema {v}->11 rows and SHA-256 preserved \[(.*?)\]", report)
            need(found and "incompatible Hub rejected" in report, "migration evidence")
            migrations.append(bytes(int(x, 16) for x in found[1].split(", ")).hex())
        test(r, archive, backend + "_storage_contracts", ignored=ignored)
        report = test(r, admission, backend + "_first_connection", ignored=ignored)
        need("denied on connection #1" in report and
             "signed erased principal rejected as banned before slot allocation" in report, "prejoin check")
        report = test(r, archive, backend + "_incident_retention", ignored=ignored)
        need("report playback ready" in report, "report playback")
        incidents.extend(re.findall(r"EVD1 unranked after GC visible=3000 resets=3 checkpoints=14 state=(\w+)", report))
        report = test(r, archive, backend + "_stored_lcl1", ignored=ignored)
        proofs.extend(re.findall(r"LCL1 stored sha256=([a-f0-9]{64}) tampered=8/8 ns=(\d+)", report))
        r.measured(backend)
    test(r, archive, "legacy_versions_remain_readable")
    need("sealed CGH1 CGH2 CGH3 CGH4" in test(r, archive, "frozen_render_tapes"), "ghost compatibility")
    test(r, admission, "stored_local_and_lossy_udp_inputs_reproduce_subtick_finishes")
    need(len(incidents) == 4 and len(set(incidents)) == 1, "incident state mismatch")
    need(len(migrations) == 7 and len(set(migrations)) == 1, "migration content mismatch")
    need(len(proofs) == 2 and proofs[0] == proofs[1] and proofs[0][1] == "1731091123", "stored LCL1 mismatch")
    r.metrics.update(incidents=incidents, migrations=migrations, lcl1_sha256=proofs[0][0],
                     lcl1_ns=int(proofs[0][1]), first_join_denied=2,
                     rejected_lcl1_tampers=16, legacy=["VFY1", "VFY2", "CGH1", "CGH2", "CGH3", "CGH4"])
    r.measured("reopen", "evidence")
    r.witness.update(completeness=True, perturbation=True)


def protocol(r):
    net = r.compile("net", "lib")
    transport = r.compile("net", "test", "transport")
    archive = r.compile("net", "test", "crv19_envelope")
    envelope = r.compile("net", "test", "crv20_envelope")
    handshake = r.compile("net", "test", "handshake")
    endpoint = r.compile("server", "lib")
    server = r.compile("server", "test", "runtime", "test-support")
    dedicated = r.compile("server", "test", "dedicated")
    client = r.compile("client", "lib")
    native = r.compile("client", "bin-test")
    r.begin()
    capture = test(r, net, "echo_before_keys_mac_replay_and_reorder")
    match = re.search(r"wire capture packets=(\d+) clear_private_fields=0", capture)
    need(match and int(match[1]) >= 6, "missing private datagram capture")
    report = test(r, transport, "", 24)
    old = test(r, archive, "", 2)
    need("original_source_all_23_packets_and_13_reliable_keys" in old and
         "frozen_hello_and_query_get_readable_typed_upgrade" in old, "CRV19 preservation")
    test(r, net, "version_windows_choose_the_highest_common_protocol")
    test(r, net, "frame_bounds_revision_and_switches_are_independent_of_archived_physics")
    test(r, net, "cet3_signed_time_bounds_and_exclusive_expiry")
    test(r, net, "lease_clamps_to_claim_and_retains_issuer_key_and_subject")
    test(r, handshake, "", 4)
    admission = test(r, endpoint, "runtime::wire::tests", 6)
    need("staged_join_retry_confirms_liveness_without_advancing_prediction" in admission,
         "staged Join liveness")
    test(r, client, "config::trust::tests", 2)
    test(r, native, "rejoin_and_resume_ignore_display_text")
    test(r, client, "fastdl_and_resume_keep_the_original_signer_during_dual_pin_rotation")
    test(r, client, "texture_repack_joins_but_changed_plane_or_hull_gets_typed_map_mismatch")
    freeze = test(r, envelope, "", 7)
    for check in ("all_23_packet_envelopes", "all_13_reliable_envelopes_and_directions",
                  "reserved_tags_and_state_bits_cannot_alias_live_actions",
                  "unassigned_keys_ack_only_the_fragment_received_without_assembly",
                  "discovery_rejects_v18_preserves_future_bits_and_never_amplifies",
                  "one_hundred_thousand_mutated_and_arbitrary_inputs_do_not_panic",
                  "eight_maximum_definitions_and_all_24_signed_lanes_fit_sealed_packets"):
        need(check in freeze, "missing CRV20 test " + check)
    for check in ("discovery_and_frozen_crv16_crv17_refusal", "channel_navigation_rejects_retired_scopes",
                  "all_32_channels_fit_without_dropping_destinations",
                  "frozen_crv14_headers_are_ignored", "third_widget_is_independent", "spaced_samples_survive",
                  "selective_retries_follow", "actual_udp_loss_jitter_bursts"):
        need(check in report, "missing protocol test " + check)
    complete = re.findall(r"ordered (\S+) delivered=1000 lost=(\d+)/(\d+) resent=(\d+) overflow=19/19", report)
    need(len(complete) == 3 and all(int(row[-1]) > 0 and int(row[1]) > 0 for row in complete),
         "incomplete event delivery or perturbation")
    test(r, dedicated, "same_tick_broadcasts_arrive_in_order_across_a_lost_snapshot_window")
    for case in ("preflight_uses_live_serial_and_resume_uses_only_previous_grant",
                 "scoped_catalog_can_prepare_before_promotion_and_bad_summary_recovers",
                 "moderation_across_worlds_separates_session_and_account_numbers",
                 "persisted_rotation_and_preload_commit_are_live", "cancelled_enter_rolls_back",
                 "committed_ban_mid_transfer_refuses_target_before_slot",
                 "crash_rebind_and_persisted_key_rolling_restart"):
        test(r, server, case)
    need("route_unchanged=true" in test(r, server, "signed_transfer_cross_world_spectate_preserves_route_and_identity"),
         "transfer opened new route")
    roster = test(r, server, "landing_500_hidden_last_page_and_300_votes")
    need("500/500 hidden=true page=16/16 RTV 299=false 300=true" in roster, "incomplete roster")
    sound = test(r, client, "commit_retargets_soundscape_without_reopening_the_device")
    need("soundscape_switches=150 device_opens=1" in sound, "audio handle lost")
    test(r, client, "transfer_silences_queued_old_map_music")
    r.metrics.update(version=20, archived_version=19, packet_kinds=23, reliable_keys=13, wire_fuzz=100000,
                     encrypted_capture=int(match[1]), plaintext_private=0, ordered=complete,
                     hidden_roster=500, rtv=300, commits_reconnected=0, audio_null_device_opens=1)
    r.measured("packets", "recovery", "device")
    r.witness.update(completeness=True, perturbation=True)


def wire(r):
    endpoint = r.compile("server", "lib")
    server = r.compile("server", "test", "runtime", "test-support")
    r.begin()
    test(r, endpoint, "count_all_expired_slots_once_even_during_catch_up")
    test(r, server, "planted_delay_counts_from_release")
    negative = test(r, endpoint, "readback_rejects_small_kernel_buffer")
    need("tiny socket" in negative and "INVALID" in negative, "missing clamp rejection")
    report = test(r, server, "socket_limits_and_fair_scheduled_release", ignored=True)
    queues = re.findall(r"endpoint=(\w+) requested=(\d+) rcvbuf=(\d+) sndbuf=(\d+) qualified=true", report)
    need(len(queues) == 2 and "overrun=4 late_resets=4 over_budget=4 simulation_ticks=6" in report
         and "packets=256/256" in report, "scheduling coverage")
    delay = test(r, server, "delayed_preload_retirement_preserves_sibling_ticks", ignored=True)
    need("retired=3 delayed_ms=120 siblings=5 late=0" in delay and "drained=3" in delay, "storage isolation")
    r.metrics.update(queues=queues, expired_slots=4, steps=6, retirement_jobs=3, delayed_ms=120,
                     drain_recovered=256)
    r.measured("getsockopt", "scheduled", "packets", "recovery")
    r.witness.update(completeness=True, perturbation=True)


def authority(r):
    """Fault injection and independently exercised lifecycle transitions."""
    verification = r.compile("db", "test", "verification", "test-support")
    service = r.compile("db", "test", "service", "postgres,test-support")
    db = r.compile("db", "lib")
    server = r.compile("server", "test", "runtime", "test-support")
    plugins = r.compile("plugins", "lib")
    r.begin()
    test(r, verification, "", 10)
    test(r, server, "listed_wr_survives_udp_disconnect_during_verification")
    test(r, db, "newly_eligible_after_staging_retries_without_losing_media")
    test(r, db, "one_transaction_orders_a_tie_and_rolls_back_every_record_on_failure")
    test(r, service, "offline_drain_observes_prior_jobs_and_releases_worker_on_error")
    need("transient failure=1 retries=1 subscriptions=10 no further commit" in
         test(r, service, "sqlite_retry_after_failed_publication_without_another_write"), "SQLite cursor")
    need("PG lost commit ACK recovered=1 rows=1 epoch_delta=1 NOTIFY=1" in
         test(r, service, "committed_receipt_and_policy_epoch_are_exactly_once", ignored=True), "PG commit ACK")
    for test_name in ("slow_storage_cannot_block_a_tick", "saturated_worker_retries_owned_jobs_in_order",
                      "capacity_includes_delivered_but_unread_results_and_shutdown_drains"):
        test(r, plugins, test_name)
    cases = (
        "rotate_back_to_occupied_overtime_promotes_existing_world_and_only_one_electorate",
        "two_static_channels_survive_a_drop_to_fourteen_and_drain_after_grace",
        "disconnect_mid_transfer_and_failed_prepare_leave_source_intact",
        "cancelled_enter_rolls_back_on_original_route",
        "afk_eviction_and_panic_quarantine_do_not_stop_another_world",
        "signed_lazy_rotation_and_slow_map_evacuation_keep_the_route",
        "crash_rebind_and_persisted_key_rolling_restart",
        "world_identity_includes_bonus_edits_even_when_main_is_unchanged",
        "committed_ban_mid_transfer_refuses_target_before_slot",
        "resource_ceiling_defers_load_and_invalid_map_rolls_back",
        "persisted_rotation_and_preload_commit_are_live",
        "signed_transfer_cross_world_spectate_preserves_route_and_identity",
        "overtime_survives_zone_edit_afk_and_auto_transfer_and_verifies_original_proof",
    )
    reports = [test(r, server, name) for name in cases]
    finish = re.search(r"Overtime verified (\d+) ns under original layout, ([1-9]\d*) anchored checks", reports[-1])
    need(finish and int(finish[1]) > 0, "protected proof")
    busy = test(r, server, "blocked_outbox_retries_ack_and_recovers_crash_after_promotion")
    for crash in ("false", "true"):
        need(f"outbox crash={crash} sibling_ticks>=20 activation=1 ack=1" in busy, "busy control queue")
    need("ticks=10000 finishes=50 courses_compiled=0 deletion=1" in
         test(r, server, "unchanged_saved_zones_skip_compile_and_deletion_compiles_once"), "digest")
    r.metrics.update(pg_ack_loss_recovered=1, sql_retry=1, transitions=cases, outbox_restarts=1,
                     ticks=10000, finishes=50, unchanged=0, deletion=1,
                     protected_ns=int(finish[1]), checkpoints=int(finish[2]))
    r.measured("retry", "ACK", "transitions", "publication", "zones", "pressure")
    r.witness.update(completeness=True, perturbation=True)


def capture(r):
    plugins = r.compile("plugins", "lib")
    session = r.compile("plugins", "test", "session")
    golden = r.compile("server", "test", "dedicated")
    r.begin()
    test(r, plugins, "rolling_window_spans_restarts_without_duplicate_inputs_or_tick_allocations")
    test(r, plugins, "lossless_compared_with_legacy_on_wide_deltas_and_random_seeks")
    report = test(r, plugins, "exact_evidence_after_every_tick_reset_and_proof_limit_eviction")
    # Exercise live LCL1 capture up to the exact overflow boundary. Historical
    # incident playback is checked independently in the storage case.
    cases = {12000: (12000, 12000, "a43ea7e403cf7a2470abe84d39cbef43efefd255ca77316c85962a42e864c3ee"),
             500005: (310193, 1212, "6844aad712c5376a05fc2b766f836d90871c7a30f5f1dea7227ebf916a031350")}
    for ticks, (checked, anchors, digest) in cases.items():
        resets = "true" if ticks == 12000 else "false"
        need(f"stream ticks={ticks} resets={resets} alloc=0 checked={checked} checkpoints={anchors} sha={digest}"
             in report, f"capture {ticks}")
    observed = test(r, session, "live_and_ghost_spectators_hold_no_capture")
    need("spectator ticks=24000 live_bytes=0 ghost_bytes=0 resumed=true" in observed, "spectators")
    launch = test(r, session, "long_start_wait_keeps_a_verifiable_takeoff")
    need("idle=12270 prelaunch=kept verified=3305 jumps=1 elapsed_ns=2121687949" in launch, "takeoff")
    test(r, golden, "golden_cin_wr_regression")
    r.metrics.update(rate=128, streams=cases, spectators=24000, captured_bytes=0,
                     push_allocations=0, proof_ns=2121687949)
    r.measured("streams", "allocations", "live", "proof")
    r.witness.update(completeness=True, perturbation=True)
