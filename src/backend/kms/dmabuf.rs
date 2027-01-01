// SPDX-License-Identifier: GPL-3.0-only

use super::{GbmGlowBackend, InnerDevice};
use anyhow::{Context, Result};
use smallvec::SmallVec;
use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        drm::{DrmDeviceFd, DrmNode},
    },
    reexports::wayland_server::Client,
};
use tracing::debug;

/// Respect an explicit linux-dmabuf v6 sampling device. Otherwise prefer the
/// primary node, but matching formats alone do not guarantee cross-GPU import.
pub(super) fn import_on_device<N: Copy + Eq + std::fmt::Debug, D, T>(
    requested: Option<N>,
    primary: Option<N>,
    mut devices: impl Iterator<Item = (N, bool, D)>,
    mut import: impl FnMut(D) -> Result<T>,
) -> Result<(N, T)> {
    if let Some(node) = requested {
        let (_, _, device) = devices
            .find(|(n, _, _)| *n == node)
            .with_context(|| format!("No device for requested DMA-BUF node {node:?}"))?;
        return import(device).map(|result| (node, result));
    }

    // Keep the normal single-GPU path allocation-free. Devices enumerated
    // before the primary must still be tried if the primary rejects the buffer.
    let mut candidates = SmallVec::<[(N, D); 4]>::new();
    for (node, supported, device) in devices {
        if supported {
            if Some(node) == primary {
                candidates.insert(0, (node, device));
            } else {
                candidates.push((node, device));
            }
        }
    }

    let mut last_error = None;
    for (node, device) in candidates {
        match import(device) {
            Ok(result) => {
                if last_error.is_some() {
                    debug!(?node, "Imported DMA-BUF on an alternate render node");
                }
                return Ok((node, result));
            }
            Err(err) => {
                debug!(?node, ?err, "DMA-BUF import failed on render node");
                last_error = Some(err);
            }
        }
    }

    Err(last_error
        .unwrap_or_else(|| anyhow::anyhow!("No GPU supports this DMA-BUF format and modifier")))
}

impl InnerDevice {
    /// A rejected probe must not pin an otherwise idle GPU to this client.
    pub(super) fn import_dmabuf(
        &mut self,
        dmabuf: &Dmabuf,
        client: Option<&Client>,
        primary: Option<&DrmNode>,
        api: &mut GbmGlowBackend<DrmDeviceFd>,
    ) -> Result<bool> {
        let new_client = client.filter(|client| self.active_clients.insert(client.id()));
        let result = (|| {
            if client.is_some() {
                self.update_egl(primary, api)?;
            }
            let egl = self.egl.as_ref().context("Missing EGL display")?;
            let image = egl
                .display
                .create_image_from_dmabuf(dmabuf)
                .context("Failed to create EGLImage from DMA-BUF")?;
            // SAFETY: the probe image belongs to this display and is never bound.
            unsafe {
                smithay::backend::egl::ffi::egl::DestroyImageKHR(
                    **egl.display.get_display_handle(),
                    image,
                );
            }
            Ok(new_client.is_some())
        })();
        if result.is_err()
            && let Some(client) = new_client
        {
            self.active_clients.remove(&client.id());
            self.update_egl(primary, api)?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::import_on_device;
    use anyhow::bail;

    #[test]
    fn retries_after_egl_rejects_a_supported_format() {
        // Both GPUs advertise the same format/modifier. The render node
        // allocated for capture comes before the primary in enumeration order.
        let devices = [(128, true, 128), (129, true, 129), (130, true, 130)];
        let mut attempts = Vec::new();
        let imported = import_on_device(None, Some(129), devices.into_iter(), |node| {
            attempts.push(node);
            if node == 129 {
                bail!("EGL_BAD_ALLOC");
            }
            Ok(true)
        });
        assert_eq!(imported.unwrap(), (128, true));
        assert_eq!(attempts, [129, 128]);
    }

    #[test]
    fn stops_at_the_primary_on_success() {
        let devices = [(128, true, 128), (129, true, 129)];
        let imported = import_on_device(None, Some(129), devices.into_iter(), |node| {
            assert_eq!(node, 129);
            Ok(false)
        });
        assert_eq!(imported.unwrap(), (129, false));
    }

    #[test]
    fn skips_unsupported_modifiers_and_retries_other_candidates() {
        let devices = [(1, false, 1), (2, true, 2), (3, false, 3), (4, true, 4)];
        let mut attempts = Vec::new();
        let imported = import_on_device(None, Some(1), devices.into_iter(), |node| {
            attempts.push(node);
            if node == 2 {
                bail!("import failed");
            }
            Ok(())
        });
        assert_eq!(imported.unwrap().0, 4);
        assert_eq!(attempts, [2, 4]);
    }

    #[test]
    fn respects_explicit_sampling_device_even_on_failure() {
        let devices = [(1, true, 1), (2, true, 2)];
        let mut attempts = Vec::new();
        let result = import_on_device(
            Some(2),
            Some(1),
            devices.into_iter(),
            |node| -> anyhow::Result<()> {
                attempts.push(node);
                bail!("requested device rejected buffer")
            },
        );
        assert!(result.is_err());
        assert_eq!(attempts, [2]);
    }

    #[test]
    fn missing_requested_device_does_not_redirect_to_primary() {
        let devices = [(1, true, ())];
        let result = import_on_device(Some(2), Some(1), devices.into_iter(), |_| Ok(()));
        assert!(result.is_err());
    }

    #[test]
    fn propagates_failure_after_exhausting_compatible_devices() {
        let mut attempts = Vec::new();
        let devices = [(1, true, 1), (2, true, 2)];
        let result = import_on_device(
            None,
            Some(1),
            devices.into_iter(),
            |node| -> anyhow::Result<()> {
                attempts.push(node);
                bail!("rejected on {node}")
            },
        );
        assert_eq!(attempts, [1, 2]);
        assert_eq!(result.unwrap_err().to_string(), "rejected on 2");
    }

    #[test]
    fn handles_a_missing_primary_without_panicking() {
        let devices = [(1, true, ())];
        let result = import_on_device(None, None, devices.into_iter(), |_| Ok(()));
        assert_eq!(result.unwrap().0, 1);

        let devices = [(1, false, ())];
        let result = import_on_device(None, None, devices.into_iter(), |_| Ok(()));
        assert!(result.is_err());
    }
}
