use super::*;

fn idle_for(idle_ms: u64) -> Snapshot {
    Snapshot { idle_ms: Some(idle_ms), ..Snapshot::default() }
}

#[test]
fn mode_parses_the_documented_values() {
    assert_eq!(Mode::parse(None), Mode::Auto);
    assert_eq!(Mode::parse(Some("auto")), Mode::Auto);
    assert_eq!(Mode::parse(Some("always")), Mode::Always);
    assert_eq!(Mode::parse(Some("0")), Mode::Off);
    assert_eq!(Mode::parse(Some("off")), Mode::Off);
    assert_eq!(Mode::parse(Some("nonsense")), Mode::Auto);
}

#[test]
fn auto_shows_while_working_and_lingers_then_hides() {
    assert!(!visible(Mode::Auto, &Snapshot::default()));
    let translating = Snapshot { in_flight: 1, ..idle_for(LINGER_MS * 2) };
    let building = Snapshot { building: 1, ..idle_for(LINGER_MS * 2) };
    assert!(visible(Mode::Auto, &translating));
    assert!(visible(Mode::Auto, &building));
    assert!(visible(Mode::Auto, &idle_for(LINGER_MS - 1)));
    assert!(!visible(Mode::Auto, &idle_for(LINGER_MS)));
}

#[test]
fn always_and_off_ignore_activity() {
    assert!(visible(Mode::Always, &Snapshot::default()));
    assert!(!visible(Mode::Off, &Snapshot { building: 9, ..idle_for(0) }));
}

/// A source or program digest made of one repeated character.
fn digest(of: char) -> String {
    std::iter::repeat_n(of, 64).collect()
}

#[test]
fn a_program_is_counted_once_however_many_requests_it_takes() {
    let mut shaders = Shaders::default();
    // Two roots of one program, its linked pair and its narrow-wave variant.
    shaders.sources.insert(digest('a'), digest('p'));
    shaders.sources.insert(digest('b'), digest('p'));
    assert!(shaders.record(&digest('a'), Shader::Translated));
    for key in [digest('b'), format!("{}_{}_{}", digest('b'), digest('c'), digest('d')), format!("{}_w32", digest('a'))] {
        assert!(!shaders.record(&key, Shader::Cached), "{key}");
    }
    assert!(shaders.record(&digest('e'), Shader::Cached));
    assert_eq!(shaders.counts, ShaderCounts { translated: 1, cached: 1, ..ShaderCounts::default() });
}

#[test]
fn a_program_is_unsupported_only_when_no_request_for_it_compiles() {
    let mut shaders = Shaders::default();
    shaders.sources.insert(digest('a'), digest('p'));
    shaders.sources.insert(digest('b'), digest('p'));
    assert!(shaders.record(&digest('a'), Shader::Unsupported));
    assert_eq!(shaders.counts.unsupported, 1);
    assert!(shaders.record(&digest('b'), Shader::Translated));
    // A later pipeline repeats the refused attempt.
    assert!(!shaders.record(&digest('a'), Shader::Unsupported));
    assert_eq!(shaders.counts, ShaderCounts { translated: 1, ..ShaderCounts::default() });
}

#[test]
fn a_later_result_replaces_a_timeout() {
    let mut shaders = Shaders::default();
    assert!(shaders.record("a", Shader::TimedOut));
    assert!(!shaders.record("a", Shader::TimedOut));
    assert!(shaders.record("a", Shader::Unsupported));
    assert!(shaders.record("a", Shader::Translated));
    assert!(!shaders.record("a", Shader::TimedOut));
    assert_eq!(shaders.counts, ShaderCounts { translated: 1, ..ShaderCounts::default() });
}

#[test]
fn the_pack_total_reads_a_number() {
    assert_eq!(parse_total(Some(" 25889 ")), 25_889);
    assert_eq!(parse_total(Some("many")), 0);
    assert_eq!(parse_total(None), 0);
}

#[test]
fn numbers_are_grouped_in_threes() {
    assert_eq!(grouped(0), "0");
    assert_eq!(grouped(999), "999");
    assert_eq!(grouped(1000), "1,000");
    assert_eq!(grouped(1234567), "1,234,567");
}

#[test]
fn lines_describe_the_counts() {
    let text = lines(&Snapshot {
        in_flight: 3,
        building: 2,
        built: 5120,
        failed: 32,
        stand_ins: 1024,
        shaders: ShaderCounts { translated: 898, cached: 336, unsupported: 12, timed_out: 0 },
        idle_ms: Some(0),
        total: 0,
        ..Snapshot::default()
    });
    assert_eq!(text[0], "TuxBox  |  translating 3, building 2");
    assert_eq!(text[1], "1,234 shaders compiled  (898 new)");
    assert_eq!(text[2], "12 unsupported");
    assert_eq!(text[3], "pipelines 5,120 | failed 32 | empty 1,024");
    assert_eq!(lines(&Snapshot::default())[0], "TuxBox  |  idle");
    let of_pack = Snapshot { total: 25_889, shaders: ShaderCounts { cached: 18_818, ..ShaderCounts::default() }, ..Snapshot::default() };
    assert_eq!(lines(&of_pack)[1], "18,818 / 25,889 shaders (0 new)");
    let es = lines_for(&of_pack, crate::present::overlay::Locale::Es);
    assert_eq!(es[0], "TuxBox  |  inactivo");
    assert_eq!(es[1], "18,818 / 25,889 shaders (0 nuevos)");
    assert_eq!(es[4], "sin compilaciones pendientes");
}

#[test]
fn lines_fit_the_panel_with_large_counts() {
    let busy = Snapshot {
        in_flight: 32,
        building: 32,
        built: 99_999,
        failed: 9_999,
        stand_ins: 99_999,
        shaders: ShaderCounts { translated: 99_999, cached: 0, unsupported: 99_999, timed_out: 999 },
        idle_ms: Some(0),
        total: 99_999,
        compiling: 32,
        queued: 9_999,
        longest: Some((0xffff_ffff, 99_999)),
    };
    let max_cols = crate::present::overlay::layout::PROGRESS_COLUMNS as usize;
    for locale in crate::present::overlay::Locale::ALL {
        let mut lines = lines_for(&busy, locale);
        let badge = header_badge(&busy, locale, Some(999_999));
        crate::present::overlay::layout::fit_progress_title(&mut lines[0], &badge);
        assert!(lines[0].chars().count() + 2 + badge.chars().count() <= max_cols);
        for line in lines {
            assert!(
                line.chars().count() <= max_cols,
                "{locale:?} exceeds {max_cols} columns ({} cols): {line}",
                line.chars().count()
            );
        }
    }
}

#[test]
fn locale_parses_english_and_spanish_values() {
    use crate::present::overlay::Locale;
    assert_eq!(Locale::parse(None), Locale::En);
    assert_eq!(Locale::parse(Some("")), Locale::En);
    assert_eq!(Locale::parse(Some("en")), Locale::En);
    assert_eq!(Locale::parse(Some("es")), Locale::Es);
    assert_eq!(Locale::parse(Some("es-ES")), Locale::Es);
    assert_eq!(Locale::parse(Some("ES_MX.UTF-8")), Locale::Es);
    assert_eq!(Locale::parse(Some("fr")), Locale::En);
}

#[test]
fn background_compiles_are_counted_while_queued_and_compiling() {
    let before = snapshot();
    let first = background("CS 158f5f4c request=0123");
    let second = background("CS 2c8263f5 request=4567");
    second.queued();
    let now = snapshot();
    assert_eq!((now.compiling - before.compiling, now.queued - before.queued), (1, 1));
    assert!(now.working(), "pending compiles keep the panel up");
    second.compiling();
    assert_eq!(snapshot().compiling - before.compiling, 2);
    drop(first);
    drop(second);
    let after = snapshot();
    assert_eq!((after.compiling, after.queued), (before.compiling, before.queued));
}

#[test]
fn the_fifth_line_names_the_longest_compile() {
    let idle = lines(&Snapshot::default());
    assert_eq!(idle[4], "no pipeline compiles pending");
    let busy = Snapshot { compiling: 1, queued: 24, longest: Some((0x158f_5f4c, 45)), ..Snapshot::default() };
    assert_eq!(lines(&busy)[4], "compiling 1 + 24 queued | CS 158f5f4c 45s");
    assert!(busy.working());
}

#[test]
fn a_label_gives_its_program_hash() {
    assert_eq!(program_hash("CS 158f5f4c request=0123"), Some(0x158f_5f4c));
    assert_eq!(program_hash("CS null"), None);
}

#[test]
fn shader_eta_projects_recent_progress_to_the_displayed_total() {
    use crate::present::overlay::Locale;
    let mut eta = ShaderEta::default();
    let mut snapshot = Snapshot { total: 1_000, ..Snapshot::default() };
    for block in 0..5 {
        snapshot.shaders.cached = 30 * block;
        assert_eq!(eta.seconds(&snapshot, Duration::from_secs(u64::from(30 * block))), None);
    }
    snapshot.shaders.cached = 150;
    let estimate = eta.seconds(&snapshot, Duration::from_secs(150));
    assert_eq!(estimate, Some(850));
    assert_eq!(header_badge(&snapshot, Locale::En, estimate), "ETA ~15m | 15%");
    assert_eq!(header_badge(&snapshot, Locale::Es, Some(5_700)), "Faltan ~1h35m | 15%");
    assert_eq!(eta.seconds(&snapshot, Duration::from_secs(240)), None);
    assert_eq!(header_badge(&snapshot, Locale::En, None), "15%");

    snapshot.shaders.cached = 1_000;
    assert_eq!(eta.seconds(&snapshot, Duration::from_secs(245)), None);
    assert_eq!(header_badge(&snapshot, Locale::En, None), "100%");
    snapshot.total = 0;
    assert_eq!(eta.seconds(&snapshot, Duration::from_secs(250)), None);
    assert!(header_badge(&snapshot, Locale::En, None).is_empty());
}

#[test]
fn shader_eta_resists_cache_bursts_and_adapts_to_a_sustained_change() {
    let mut eta = ShaderEta::default();
    let mut snapshot = Snapshot { total: 10_000, ..Snapshot::default() };
    let mut estimates = Vec::new();
    for (index, compiled) in [0, 30, 60, 90, 120, 150, 450, 750, 780, 810, 840, 900, 960, 1_020].into_iter().enumerate() {
        snapshot.shaders.cached = compiled;
        let now = Duration::from_secs(index as u64 * 30);
        estimates.push(eta.seconds(&snapshot, now));
    }

    assert_eq!(estimates[5], Some(9_850));
    // Two blocks at ten times the usual throughput must not move the
    // displayed time by more than a minute per 30-second block.
    for pair in estimates[5..].windows(2) {
        assert!(pair[0].unwrap().abs_diff(pair[1].unwrap()) <= 60);
    }
    assert!(estimates[13].unwrap() < estimates[7].unwrap());
}

#[test]
fn shader_eta_relearns_after_a_phase_change_or_a_gap_between_presents() {
    let mut eta = ShaderEta::default();
    let mut snapshot = Snapshot { total: 10_000, ..Snapshot::default() };
    let mut update = |time, count| {
        snapshot.shaders.cached = count;
        eta.seconds(&snapshot, Duration::from_secs(time))
    };
    for i in 0..5 {
        assert_eq!(update(30 * i, 30 * i as u32), None);
    }
    assert_eq!(update(150, 150), Some(9_850));
    assert_eq!(update(151, 6_000), None);
    for i in 1..5 {
        assert_eq!(update(151 + 30 * i, 6_000 + 60 * i as u32), None);
    }
    assert_eq!(update(301, 6_300), Some(1_850));
    assert_eq!(update(450, 6_310), None);
}
