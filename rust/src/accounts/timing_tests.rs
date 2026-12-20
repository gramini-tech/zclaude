//! What the launcher pays per launch: the two fast checks answer from `stat`
//! alone; a plan is needed only when they say no.

use std::time::Instant;

use crate::accounts::settings_sync::{Paths, plan_settings, settings_current, sync_settings};
use crate::accounts::share::{apply_links, links_current, plan_links};
use crate::accounts::test_support::{Scratch, rich_default};

#[test]
fn the_fast_checks_are_microseconds_and_an_up_to_date_profile_plans_nothing() {
    let scratch = Scratch::new();
    rich_default(&scratch);
    let config = scratch.path("zclaude/profiles/a/home");
    let root = scratch.path("zclaude/profiles/a");
    std::fs::create_dir_all(&config).unwrap();
    let config = config.to_string_lossy().into_owned();
    let default = scratch.default_dir();
    apply_links(&plan_links(&default, &config, (true, true)).unwrap(), 0).unwrap();
    let paths = Paths::new(&default, &root.to_string_lossy(), &config);
    let lock = scratch.home.credentials_lock();
    sync_settings(&paths, false, &lock).unwrap();

    let rounds: u128 = 2_000;
    let started = Instant::now();
    for _ in 0..rounds {
        assert!(links_current(&default, &config, (true, true)));
    }
    let per_links = started.elapsed().as_micros() / rounds;
    let started = Instant::now();
    for _ in 0..rounds {
        assert!(settings_current(&paths));
    }
    let per_settings = started.elapsed().as_micros() / rounds;
    let started = Instant::now();
    let plan = plan_links(&default, &config, (true, true)).unwrap();
    let plan_links_us = started.elapsed().as_micros();
    let started = Instant::now();
    let settings_plan = plan_settings(&paths, false).unwrap();
    let plan_settings_us = started.elapsed().as_micros();
    let started = Instant::now();
    let again = sync_settings(&paths, false, &lock).unwrap();
    let full_sync_us = started.elapsed().as_micros();
    eprintln!(
        "links_current {per_links} us, settings_current {per_settings} us, plan_links {plan_links_us} us, plan_settings {plan_settings_us} us, a full sync that finds nothing {full_sync_us} us (18 shared items, {} link actions, {} settings actions)",
        plan.actions.len(),
        settings_plan.actions.len()
    );
    assert!(
        plan.actions.is_empty() && settings_plan.actions.is_empty(),
        "an up-to-date profile plans nothing"
    );
    assert!(!again.pushed && again.folded.is_empty());
    // Loose bounds only: the machine is shared with other builds, and a wall
    // clock under load says nothing about the work done. A parse or a walk per
    // launch would blow past these by orders of magnitude.
    assert!(
        per_links < 50_000,
        "{per_links} us per launch for the links check"
    );
    assert!(
        per_settings < 50_000,
        "{per_settings} us per launch for the settings check"
    );
}
