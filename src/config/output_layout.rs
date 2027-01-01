// SPDX-License-Identifier: GPL-3.0-only

//! Selection of a saved display layout for the currently connected displays.
//!
//! Connector names depend on the order the kernel registers GPUs and ports in, so they may
//! refer to a different display after a reboot. Saved displays are therefore assigned by what
//! is known about the physical display. The connector name is only used for sets that were
//! saved under exactly the current names and can't be told apart any other way.

use cosmic_comp_config::output::comp::{
    OutputConfig, OutputIdentity, OutputInfo, OutputState, OutputsConfig, SavedIdentities,
};
use std::collections::HashMap;
use tracing::{error, warn};

/// A currently connected display
#[derive(Debug, Clone)]
pub struct Screen {
    pub info: OutputInfo,
    pub identity: OutputIdentity,
}

/// How the current layout may be persisted
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Persist {
    /// The layout was set by the user, or restored from such a layout without ambiguity.
    Confirmed,
    /// The layout was generated or read from a set without identities.
    /// It is stored, but must not take precedence over a confirmed layout.
    #[default]
    Unconfirmed,
    /// The layout is a fallback, it must not replace the saved one.
    Frozen,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectedLayout {
    /// In the same order as the screens passed to [`select_layout`]
    pub configs: Vec<OutputConfig>,
    pub persist: Persist,
}

/// Returns the serial, unless it is empty or a placeholder used by multiple displays.
pub fn reliable_serial(serial: &str) -> Option<String> {
    let serial = serial.trim();
    let digits = serial
        .strip_prefix("0x")
        .unwrap_or(serial)
        .trim_start_matches('0');
    let first = digits.chars().next()?;
    let generic = digits.len() == 1
        || digits.chars().all(|c| c == first)
        || digits == "1010101"
        || "1234567890123456".starts_with(digits)
        || ["unknown", "none", "n/a", "default string"]
            .iter()
            .any(|placeholder| serial.eq_ignore_ascii_case(placeholder));
    (!generic).then(|| serial.to_string())
}

/// Returns the layout to use for `screens`, if there is one.
pub fn select_layout(saved: &OutputsConfig, screens: &[Screen]) -> Option<SelectedLayout> {
    if screens.is_empty() {
        return None;
    }

    let mut confirmed: Option<((usize, u64), SelectedLayout)> = None;
    let mut exact = None;
    let mut renamed: Vec<Vec<OutputConfig>> = Vec::new();

    for (infos, configs) in &saved.config {
        if infos.len() != screens.len() || configs.len() != screens.len() {
            continue;
        }
        let is_exact = infos
            .iter()
            .all(|info| screens.iter().any(|screen| screen.info == *info));
        if configs
            .iter()
            .all(|config| config.enabled == OutputState::Disabled)
        {
            if is_exact {
                error!(
                    "Broken config, all outputs disabled. Resetting... {:?}",
                    configs
                );
            }
            continue;
        }

        let identities = saved.identities.get(infos);
        let set = infos
            .iter()
            .enumerate()
            .map(|(i, info)| Screen {
                info: info.clone(),
                identity: identities
                    .and_then(|saved| saved.outputs.get(i))
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect::<Vec<_>>();
        let assignment = assign(&set, screens);

        if let Some(complete) = assignment.iter().copied().collect::<Option<Vec<_>>>() {
            let configs = remap(infos, configs, &complete, screens);
            if let Some(identities) = identities {
                let rank = (
                    complete
                        .iter()
                        .zip(&set)
                        .filter(|(j, screen)| {
                            screen.identity.serial.is_some()
                                && screen.identity.serial == screens[**j].identity.serial
                        })
                        .count(),
                    identities.generation,
                );
                if confirmed.as_ref().is_none_or(|(best, _)| rank > *best) {
                    // A display without EDID was only found by its port,
                    // it might as well be a different one.
                    let persist = if screens.iter().all(|screen| has_edid(&screen.info)) {
                        Persist::Confirmed
                    } else {
                        Persist::Unconfirmed
                    };
                    confirmed = Some((rank, SelectedLayout { configs, persist }));
                }
                continue;
            } else if !is_exact {
                renamed.push(configs);
                continue;
            }
        }

        if is_exact {
            let complete = assign_by_connector(&set, screens, assignment);
            let same_connectors = complete
                .iter()
                .zip(infos)
                .all(|(j, info)| screens[*j].info == *info);
            exact = Some(SelectedLayout {
                configs: remap(infos, configs, &complete, screens),
                // The saved identities only stay correct, if nothing moved.
                persist: if same_connectors {
                    Persist::Unconfirmed
                } else {
                    Persist::Frozen
                },
            });
            if identities.is_some() {
                warn!(
                    "Saved displays can't be identified unambiguously, using connector names instead"
                );
            }
        }
    }

    if let Some((_, layout)) = confirmed {
        return Some(layout);
    }
    if exact.is_some() {
        return exact;
    }
    // Sets without identities don't tell which one is the most recent.
    let configs = renamed.pop()?;
    if renamed.iter().any(|other| *other != configs) {
        warn!("Found contradicting layouts for the same displays, using none of them");
        return None;
    }
    Some(SelectedLayout {
        configs,
        persist: Persist::Unconfirmed,
    })
}

/// Stores the current layout
pub fn store_layout(
    saved: &mut OutputsConfig,
    mut screens: Vec<(Screen, OutputConfig)>,
    persist: Persist,
) {
    if persist == Persist::Frozen {
        return;
    }
    screens.sort_by(|(a, _), (b, _)| a.info.cmp(&b.info));

    let mut infos = Vec::with_capacity(screens.len());
    let mut outputs = Vec::with_capacity(screens.len());
    let mut configs = Vec::with_capacity(screens.len());
    for (screen, config) in screens {
        infos.push(screen.info);
        outputs.push(screen.identity);
        configs.push(config);
    }

    if persist == Persist::Confirmed && !infos.is_empty() {
        let generation = saved
            .identities
            .values()
            .map(|saved| saved.generation)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        saved.identities.insert(
            infos.clone(),
            SavedIdentities {
                generation,
                outputs,
            },
        );
    } else if saved
        .config
        .get(&infos)
        .is_some_and(|old| !same_layout(old, &configs))
    {
        // The identities belong to the layout we are replacing
        saved.identities.remove(&infos);
    }
    saved.config.insert(infos, configs);
}

/// Compares everything except for the xwayland primary, which changes independently.
fn same_layout(a: &[OutputConfig], b: &[OutputConfig]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            *a == OutputConfig {
                xwayland_primary: a.xwayland_primary,
                ..b.clone()
            }
        })
}

fn has_edid(info: &OutputInfo) -> bool {
    !matches!(info.model.as_str(), "" | "Unknown" | "0x0000")
}

fn same_model(a: &Screen, b: &Screen) -> bool {
    a.info.make == b.info.make && a.info.model == b.info.model
}

fn serials_conflict(a: &Screen, b: &Screen) -> bool {
    matches!((&a.identity.serial, &b.identity.serial), (Some(a), Some(b)) if a != b)
}

/// Assigns pairs of `saved` and `current`, where neither side has another candidate.
fn assign_unique(
    assignment: &mut [Option<usize>],
    saved: &[Screen],
    current: &[Screen],
    matches: impl Fn(&Screen, &Screen) -> bool,
) {
    let free_saved = (0..saved.len())
        .filter(|i| assignment[*i].is_none())
        .collect::<Vec<_>>();
    let free_current = (0..current.len())
        .filter(|j| !assignment.contains(&Some(*j)))
        .collect::<Vec<_>>();

    for &i in &free_saved {
        let mut candidates = free_current
            .iter()
            .copied()
            .filter(|j| matches(&saved[i], &current[*j]));
        if let (Some(j), None) = (candidates.next(), candidates.next())
            && free_saved
                .iter()
                .filter(|other| matches(&saved[**other], &current[j]))
                .count()
                == 1
        {
            assignment[i] = Some(j);
        }
    }
}

/// Returns the index in `current` for every saved display that can be identified.
fn assign(saved: &[Screen], current: &[Screen]) -> Vec<Option<usize>> {
    let mut assignment = vec![None; saved.len()];

    assign_unique(&mut assignment, saved, current, |a, b| {
        has_edid(&a.info)
            && same_model(a, b)
            && a.identity.serial.is_some()
            && a.identity.serial == b.identity.serial
    });
    assign_unique(&mut assignment, saved, current, |a, b| {
        same_model(a, b)
            && !serials_conflict(a, b)
            && a.identity.path.is_some()
            && a.identity.path == b.identity.path
    });
    // `same_model` has to be unique on its own here. A conflicting serial makes it a different
    // display, but doesn't make the remaining ones of that model any less ambiguous.
    assign_unique(&mut assignment, saved, current, |a, b| {
        has_edid(&a.info) && same_model(a, b)
    });
    for (i, assigned) in assignment.iter_mut().enumerate() {
        if assigned.is_some_and(|j| serials_conflict(&saved[i], &current[j])) {
            *assigned = None;
        }
    }
    // The EDID may be temporarily unavailable
    assign_unique(&mut assignment, saved, current, |a, b| {
        !has_edid(&b.info) && a.identity.path.is_some() && a.identity.path == b.identity.path
    });

    assignment
}

/// Completes the assignment for a set that was saved with exactly the current connectors.
fn assign_by_connector(
    saved: &[Screen],
    current: &[Screen],
    mut assignment: Vec<Option<usize>>,
) -> Vec<usize> {
    assign_unique(&mut assignment, saved, current, |a, b| a.info == b.info);

    // Whatever remains lost its connector to an identified display. Both sides have the
    // same number of displays per model, so keep their relative order.
    let mut order = (0..current.len()).collect::<Vec<_>>();
    order.sort_by(|a, b| current[*a].info.cmp(&current[*b].info));
    for i in 0..saved.len() {
        if assignment[i].is_none() {
            assignment[i] = order
                .iter()
                .copied()
                .find(|j| !assignment.contains(&Some(*j)) && same_model(&saved[i], &current[*j]))
                .or_else(|| {
                    order
                        .iter()
                        .copied()
                        .find(|j| !assignment.contains(&Some(*j)))
                });
        }
    }
    assignment.into_iter().flatten().collect()
}

/// Brings the saved configs in the order of `screens` and updates references between them.
fn remap(
    infos: &[OutputInfo],
    configs: &[OutputConfig],
    assignment: &[usize],
    screens: &[Screen],
) -> Vec<OutputConfig> {
    let connectors = infos
        .iter()
        .zip(assignment)
        .map(|(info, j)| (info.connector.as_str(), &screens[*j].info.connector))
        .collect::<HashMap<_, _>>();
    let mut remapped = vec![OutputConfig::default(); screens.len()];
    for (config, j) in configs.iter().zip(assignment) {
        let mut config = config.clone();
        if let OutputState::Mirroring(source) = &config.enabled {
            config.enabled = match connectors.get(source.as_str()) {
                Some(connector) => OutputState::Mirroring((*connector).clone()),
                None => OutputState::Enabled,
            };
        }
        remapped[*j] = config;
    }
    remapped
}

#[cfg(test)]
mod tests;
