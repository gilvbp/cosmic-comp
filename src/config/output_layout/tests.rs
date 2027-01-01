// SPDX-License-Identifier: GPL-3.0-only

//! Synthetic cases, none of the serials belong to real displays.

use super::*;
use cosmic_comp_config::output::comp::{AdaptiveSync, TransformDef, load_outputs};
use serde::Deserialize;

const GPU_A: &str = "pci-0000:41:00.0";
const GPU_B: &str = "pci-0000:83:00.0";

fn screen(connector: &str, model: &str, serial: &str, path: Option<String>) -> Screen {
    Screen {
        info: OutputInfo {
            connector: connector.into(),
            make: if model == "Unknown" {
                "Unknown"
            } else {
                "Vendor"
            }
            .into(),
            model: model.into(),
        },
        identity: OutputIdentity {
            serial: reliable_serial(serial),
            path,
        },
    }
}

fn port(gpu: &str, port: &str) -> Option<String> {
    Some(format!("{gpu}/{port}"))
}

fn at(x: u32) -> OutputConfig {
    OutputConfig {
        mode: ((1920, 1080), Some(60_000)),
        position: (x, 0),
        ..Default::default()
    }
}

fn save(saved: &mut OutputsConfig, layout: &[(&Screen, OutputConfig)], persist: Persist) {
    store_layout(
        saved,
        layout
            .iter()
            .map(|(screen, config)| ((*screen).clone(), config.clone()))
            .collect(),
        persist,
    );
}

fn saved(layout: &[(&Screen, OutputConfig)], persist: Persist) -> OutputsConfig {
    let mut saved = OutputsConfig::default();
    save(&mut saved, layout, persist);
    saved
}

fn positions(layout: &SelectedLayout) -> Vec<u32> {
    layout.configs.iter().map(|c| c.position.0).collect()
}

/// What `read_outputs` does after the backend accepted the layout, followed by a restart
fn apply_and_restart(saved: &OutputsConfig, screens: &[Screen]) -> (SelectedLayout, OutputsConfig) {
    let layout = select_layout(saved, screens).expect("no layout");
    let mut saved = saved.clone();
    store_layout(
        &mut saved,
        screens
            .iter()
            .cloned()
            .zip(layout.configs.iter().cloned())
            .collect(),
        layout.persist,
    );
    (layout, reload(&saved))
}

fn reload(saved: &OutputsConfig) -> OutputsConfig {
    ron::from_str(&ron::ser::to_string_pretty(saved, Default::default()).unwrap()).unwrap()
}

/// The five displays of the reported machine, with the names of both observed boot orders
fn five(first_gpu_is_a: bool) -> Vec<Screen> {
    let (a, b) = if first_gpu_is_a { (0, 3) } else { (3, 0) };
    let (ha, hb) = if first_gpu_is_a { (1, 2) } else { (2, 1) };
    vec![
        screen(
            &format!("DP-{}", a + 1),
            "Oled",
            "0x01010101",
            port(GPU_A, "DP-0"),
        ),
        screen(
            &format!("DP-{}", a + 2),
            "Uhd",
            "0x01010101",
            port(GPU_A, "DP-1"),
        ),
        screen(
            &format!("HDMI-A-{ha}"),
            "Tall",
            "TST0000017",
            port(GPU_A, "HDMI-A-0"),
        ),
        screen(
            &format!("DP-{}", b + 1),
            "Small",
            "TST0000018",
            port(GPU_B, "DP-0"),
        ),
        screen(
            &format!("HDMI-A-{hb}"),
            "Wide",
            "TST0000019",
            port(GPU_B, "HDMI-A-0"),
        ),
    ]
}

fn five_layout(screens: &[Screen]) -> Vec<(&Screen, OutputConfig)> {
    screens
        .iter()
        .enumerate()
        .map(|(i, screen)| (screen, at(i as u32 * 1000)))
        .collect()
}

#[test]
fn placeholder_serials_are_rejected() {
    for serial in [
        "",
        "  ",
        "Unknown",
        "0",
        "0x00000000",
        "0x00000001",
        "0x01010101",
        "0xFFFFFFFF",
        "00000000",
        "1111111",
        "123456789",
        "None",
    ] {
        assert_eq!(reliable_serial(serial), None, "{serial:?}");
    }
    assert_eq!(reliable_serial(" TST42 ").as_deref(), Some("TST42"));
    assert_eq!(reliable_serial("0x0001A2B3").as_deref(), Some("0x0001A2B3"));
}

#[test]
fn different_models_swap_connectors() {
    let old = [screen("DP-1", "A", "", None), screen("DP-4", "B", "", None)];
    let new = [screen("DP-1", "B", "", None), screen("DP-4", "A", "", None)];
    for persist in [Persist::Confirmed, Persist::Unconfirmed] {
        let saved = saved(&[(&old[0], at(0)), (&old[1], at(100))], persist);
        let layout = select_layout(&saved, &new).unwrap();
        assert_eq!(positions(&layout), [100, 0]);
        assert_eq!(layout.persist, persist);
    }
}

#[test]
fn equal_models_swap_connectors_with_valid_exact_key() {
    let old = [
        screen("DP-1", "A", "SER-1", None),
        screen("DP-4", "A", "SER-2", None),
    ];
    let new = [
        screen("DP-1", "A", "SER-2", None),
        screen("DP-4", "A", "SER-1", None),
    ];
    let saved = saved(&[(&old[0], at(0)), (&old[1], at(100))], Persist::Confirmed);
    // the previous lookup finds this entry and would assign it the wrong way around
    let key = new.iter().map(|s| s.info.clone()).collect::<Vec<_>>();
    assert!(saved.config.contains_key(&key));

    let (layout, saved) = apply_and_restart(&saved, &new);
    assert_eq!(positions(&layout), [100, 0]);
    assert_eq!(saved.config.len(), 1);
    // the second restore is stable and so is going back
    assert_eq!(positions(&apply_and_restart(&saved, &new).0), [100, 0]);
    assert_eq!(positions(&apply_and_restart(&saved, &old).0), [0, 100]);
}

#[test]
fn equal_models_without_serial_follow_the_port() {
    for serial in ["", "0x01010101", "DUPLICATE"] {
        let a = |name| screen(name, "A", serial, port(GPU_A, "DP-0"));
        let b = |name| screen(name, "A", serial, port(GPU_B, "DP-0"));
        let saved = saved(
            &[(&a("DP-1"), at(0)), (&b("DP-4"), at(100))],
            Persist::Confirmed,
        );
        // cardN and with it the connector names are inverted, the PCI addresses are not
        let layout = select_layout(&saved, &[b("DP-1"), a("DP-4")]).unwrap();
        assert_eq!(positions(&layout), [100, 0], "{serial:?}");
    }
}

#[test]
fn serial_wins_over_port_and_connector() {
    let old = [
        screen("DP-1", "A", "SER-1", port(GPU_A, "DP-0")),
        screen("DP-4", "A", "SER-2", port(GPU_B, "DP-0")),
    ];
    let cables_swapped = [
        screen("DP-1", "A", "SER-2", port(GPU_A, "DP-0")),
        screen("DP-4", "A", "SER-1", port(GPU_B, "DP-0")),
    ];
    let saved = saved(&[(&old[0], at(0)), (&old[1], at(100))], Persist::Confirmed);
    let layout = select_layout(&saved, &cables_swapped).unwrap();
    assert_eq!(positions(&layout), [100, 0]);
}

#[test]
fn indistinguishable_displays_keep_the_legacy_behavior() {
    let old = [
        screen("DP-1", "A", "DUP", None),
        screen("DP-4", "A", "DUP", None),
    ];
    let saved = saved(&[(&old[0], at(0)), (&old[1], at(100))], Persist::Confirmed);
    let (layout, after) = apply_and_restart(&saved, &old);
    assert_eq!(positions(&layout), [0, 100]);
    assert_eq!(after.identities, saved.identities);

    let renamed = [
        screen("DP-2", "A", "DUP", None),
        screen("DP-5", "A", "DUP", None),
    ];
    assert_eq!(select_layout(&saved, &renamed), None);
}

#[test]
fn both_boot_orders_of_two_gpus() {
    let first = five(true);
    let second = five(false);
    let mut saved = saved(&five_layout(&first), Persist::Confirmed);
    for screens in [&second, &first, &second, &second] {
        let (layout, after) = apply_and_restart(&saved, screens);
        assert_eq!(positions(&layout), [0, 1000, 2000, 3000, 4000]);
        saved = after;
    }
    assert_eq!(saved.config.len(), 2);
}

#[test]
fn most_recent_confirmed_layout_wins() {
    let first = five(true);
    let second = five(false);
    let mut saved = saved(&five_layout(&first), Persist::Confirmed);
    let changed = second
        .iter()
        .enumerate()
        .map(|(i, screen)| (screen, at(9000 - i as u32)))
        .collect::<Vec<_>>();
    save(&mut saved, &changed, Persist::Confirmed);
    // `first` still has an exact, but outdated entry
    let layout = select_layout(&saved, &first).unwrap();
    assert_eq!(positions(&layout), [9000, 8999, 8998, 8997, 8996]);
}

#[test]
fn generated_layout_does_not_replace_a_confirmed_one() {
    let first = five(true);
    let second = five(false);
    let mut saved = saved(&five_layout(&first), Persist::Confirmed);
    let generated = second.iter().map(|s| (s, at(7))).collect::<Vec<_>>();
    save(&mut saved, &generated, Persist::Unconfirmed);
    let layout = select_layout(&saved, &second).unwrap();
    assert_eq!(positions(&layout), [0, 1000, 2000, 3000, 4000]);
}

#[test]
fn detection_in_steps_keeps_every_profile() {
    let all = five(true);
    let mut saved = saved(&five_layout(&all), Persist::Confirmed);
    let three = [(&all[0], at(50)), (&all[1], at(60)), (&all[2], at(70))];
    save(&mut saved, &three, Persist::Confirmed);

    let screens = five(false);
    // a legitimate smaller profile is used
    let (layout, saved) = apply_and_restart(&saved, &screens[..3]);
    assert_eq!(positions(&layout), [50, 60, 70]);
    // an unknown set doesn't borrow from others, its generated layout is stored separately
    assert_eq!(select_layout(&saved, &screens[..4]), None);
    let mut saved = saved;
    let generated = screens[..4].iter().map(|s| (s, at(7))).collect::<Vec<_>>();
    save(&mut saved, &generated, Persist::Unconfirmed);
    // once the last one appears, the full profile is restored
    let (layout, saved) = apply_and_restart(&saved, &screens);
    assert_eq!(positions(&layout), [0, 1000, 2000, 3000, 4000]);
    assert_eq!(
        positions(&select_layout(&saved, &screens[..3]).unwrap()),
        [50, 60, 70]
    );
}

#[test]
fn missing_edid_uses_the_port_without_persisting_the_identity() {
    let good = five(true);
    let saved = saved(&five_layout(&good), Persist::Confirmed);
    let mut degraded = five(false);
    degraded[3] = screen("DP-1", "Unknown", "Unknown", port(GPU_B, "DP-0"));
    let (layout, after) = apply_and_restart(&saved, &degraded);
    assert_eq!(positions(&layout), [0, 1000, 2000, 3000, 4000]);
    assert_eq!(layout.persist, Persist::Unconfirmed);
    assert_eq!(after.identities, saved.identities);
    // and the real set is unaffected, once the EDID is back
    let layout = select_layout(&after, &five(false)).unwrap();
    assert_eq!(positions(&layout), [0, 1000, 2000, 3000, 4000]);

    // without the port nothing is known about it
    degraded[3].identity.path = None;
    assert_eq!(select_layout(&saved, &degraded), None);
}

#[test]
fn replaced_display() {
    let old = [
        screen("DP-1", "A", "SER-1", None),
        screen("DP-4", "A", "SER-2", None),
    ];
    let saved = saved(&[(&old[0], at(0)), (&old[1], at(100))], Persist::Confirmed);

    // same names: the new one takes the place of the old one, like before
    let replaced = [old[0].clone(), screen("DP-4", "A", "SER-3", None)];
    let (layout, after) = apply_and_restart(&saved, &replaced);
    assert_eq!(positions(&layout), [0, 100]);
    assert_eq!(after.identities, saved.identities);

    // the remaining one is identified, even if it is now on the connector of the old one
    let moved = [
        screen("DP-1", "A", "SER-3", None),
        screen("DP-4", "A", "SER-1", None),
    ];
    let (layout, after) = apply_and_restart(&saved, &moved);
    assert_eq!(positions(&layout), [100, 0]);
    assert_eq!(layout.persist, Persist::Frozen);
    assert_eq!(after.config, saved.config);

    // other names and another serial: a different display of the same model
    let other = [
        screen("DP-2", "A", "SER-1", None),
        screen("DP-5", "A", "SER-3", None),
    ];
    assert_eq!(select_layout(&saved, &other), None);
    // a different model never matches
    let other = [old[0].clone(), screen("DP-4", "B", "SER-2", None)];
    assert_eq!(select_layout(&saved, &other), None);
}

#[test]
fn contradicting_legacy_layouts() {
    let old = [screen("DP-1", "A", "", None), screen("DP-4", "B", "", None)];
    let older = [screen("DP-2", "A", "", None), screen("DP-5", "B", "", None)];
    let new = [screen("DP-3", "A", "", None), screen("DP-6", "B", "", None)];
    let mut saved = saved(
        &[(&old[0], at(0)), (&old[1], at(100))],
        Persist::Unconfirmed,
    );
    save(
        &mut saved,
        &[(&older[0], at(0)), (&older[1], at(100))],
        Persist::Unconfirmed,
    );
    assert_eq!(positions(&select_layout(&saved, &new).unwrap()), [0, 100]);

    save(
        &mut saved,
        &[(&older[0], at(100)), (&older[1], at(0))],
        Persist::Unconfirmed,
    );
    assert_eq!(select_layout(&saved, &new), None);
    // exact ones are not affected
    assert_eq!(positions(&select_layout(&saved, &older).unwrap()), [100, 0]);
}

#[test]
fn every_display_is_assigned_once() {
    // all rotations of four equal displays, with every combination of known serials
    for known in 0..16u32 {
        let serial = |i: usize| {
            if known & (1 << i) != 0 {
                format!("SER-{i}")
            } else {
                String::new()
            }
        };
        let name = |i: usize| format!("DP-{i}");
        let old = (0..4)
            .map(|i| screen(&name(i), "A", &serial(i), None))
            .collect::<Vec<_>>();
        let layout = old
            .iter()
            .enumerate()
            .map(|(i, s)| (s, at(i as u32)))
            .collect::<Vec<_>>();
        let saved = saved(&layout, Persist::Confirmed);
        for shift in 0..4 {
            let new = (0..4)
                .map(|i| screen(&name((i + shift) % 4), "A", &serial(i), None))
                .collect::<Vec<_>>();
            let positions = positions(&select_layout(&saved, &new).unwrap());
            for (i, position) in positions.iter().enumerate() {
                if known & (1 << i) != 0 {
                    assert_eq!(*position, i as u32);
                }
            }
            let mut sorted = positions.clone();
            sorted.sort();
            assert_eq!(sorted, [0, 1, 2, 3]);
        }
    }
}

#[test]
fn all_settings_follow_the_display() {
    let old = [
        screen("DP-1", "A", "", None),
        screen("DP-4", "B", "", None),
        screen("DP-5", "C", "", None),
    ];
    let main = OutputConfig {
        mode: ((3840, 2160), Some(119_880)),
        vrr: AdaptiveSync::Force,
        scale: 1.5,
        transform: TransformDef::_90,
        position: (300, 200),
        enabled: OutputState::Enabled,
        max_bpc: Some(10),
        xwayland_primary: true,
    };
    let mirror = OutputConfig {
        enabled: OutputState::Mirroring("DP-1".into()),
        ..at(0)
    };
    let disabled = OutputConfig {
        enabled: OutputState::Disabled,
        ..at(0)
    };
    let saved = saved(
        &[
            (&old[0], main.clone()),
            (&old[1], mirror),
            (&old[2], disabled.clone()),
        ],
        Persist::Confirmed,
    );
    let new = [
        screen("DP-1", "B", "", None),
        screen("DP-2", "C", "", None),
        screen("DP-4", "A", "", None),
    ];
    let layout = select_layout(&saved, &new).unwrap();
    assert_eq!(
        layout.configs[0].enabled,
        OutputState::Mirroring("DP-4".into())
    );
    assert_eq!(layout.configs[1], disabled);
    assert_eq!(layout.configs[2], main);
}

#[test]
fn sets_with_everything_disabled_are_ignored() {
    let screens = [screen("DP-1", "A", "", None)];
    let off = OutputConfig {
        enabled: OutputState::Disabled,
        ..at(0)
    };
    let mut saved = saved(&[(&screens[0], off)], Persist::Confirmed);
    assert_eq!(select_layout(&saved, &screens), None);
    // the generated replacement doesn't inherit the identities
    save(&mut saved, &[(&screens[0], at(0))], Persist::Unconfirmed);
    assert!(saved.identities.is_empty());
}

#[test]
fn rejected_layout_keeps_the_saved_one() {
    let screens = five(true);
    let mut saved = saved(&five_layout(&screens), Persist::Confirmed);
    let before = ron::to_string(
        &saved.config[&{
            let mut key = screens.iter().map(|s| s.info.clone()).collect::<Vec<_>>();
            key.sort();
            key
        }],
    );
    let fallback = screens.iter().map(|s| (s, at(7))).collect::<Vec<_>>();
    save(&mut saved, &fallback, Persist::Frozen);
    assert_eq!(saved.config.len(), 1);
    assert_eq!(
        ron::to_string(saved.config.values().next().unwrap()),
        before
    );
    assert_eq!(
        positions(&select_layout(&saved, &screens).unwrap()),
        [0, 1000, 2000, 3000, 4000]
    );
}

#[test]
fn changing_the_xwayland_primary_keeps_identities() {
    let screens = [screen("DP-1", "A", "SER-1", None)];
    let mut saved = saved(&[(&screens[0], at(0))], Persist::Confirmed);
    let primary = OutputConfig {
        xwayland_primary: true,
        ..at(0)
    };
    save(&mut saved, &[(&screens[0], primary)], Persist::Unconfirmed);
    assert_eq!(saved.identities.len(), 1);
}

#[test]
fn legacy_file_is_read_and_new_file_stays_readable_for_old_versions() {
    let legacy = r##"(config: {[
        (connector: "DP-1", make: "Vendor", model: "A"),
        (connector: "DP-4", make: "Vendor", model: "B"),
    ]: [
        (mode: ((1920, 1080), Some(60000)), vrr: r#false, scale: 1.0, transform: Normal,
         position: (0, 0), enabled: r#true, xwayland_primary: true),
        (mode: ((1920, 1080), Some(60000)), vrr: r#true, scale: 1.0, transform: _90,
         position: (1920, 0), enabled: mirroring("DP-1"), xwayland_primary: false),
    ]})"##;
    let path = std::env::temp_dir().join(format!("cosmic-layout-test-{}.ron", std::process::id()));
    std::fs::write(&path, legacy).unwrap();
    let mut saved = load_outputs(Some(&path));
    std::fs::remove_file(&path).unwrap();
    let screens = [
        screen("DP-1", "B", "SER-2", None),
        screen("DP-4", "A", "SER-1", None),
    ];
    let layout = select_layout(&saved, &screens).unwrap();
    assert_eq!(positions(&layout), [1920, 0]);
    assert_eq!(
        layout.configs[0].enabled,
        OutputState::Mirroring("DP-4".into())
    );

    store_layout(
        &mut saved,
        screens.iter().cloned().zip(layout.configs).collect(),
        Persist::Confirmed,
    );

    #[derive(Deserialize)]
    struct OldOutputsConfig {
        config: HashMap<Vec<OutputInfo>, Vec<OutputConfig>>,
    }
    let content = ron::ser::to_string_pretty(&saved, Default::default()).unwrap();
    let old: OldOutputsConfig = ron::from_str(&content).unwrap();
    assert_eq!(old.config, saved.config);
    assert_eq!(reload(&saved).identities, saved.identities);
}

#[test]
fn serials_are_redacted_in_debug_output() {
    let screen = screen("DP-1", "A", "SECRET-1", None);
    assert!(!format!("{screen:?}").contains("SECRET"));
}
