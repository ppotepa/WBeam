use super::super::{Activation, ActivationError};

pub fn activate() -> Result<Activation, ActivationError> {
    #[cfg(windows)]
    if let Some(value) = std::env::var_os("WBEAM_MONITOR_HANDLE").filter(|value| !value.is_empty())
    {
        let handle = value.to_string_lossy().trim().parse().map_err(|_| {
            ActivationError::Unsupported(
                "WBEAM_MONITOR_HANDLE must be a nonzero decimal HMONITOR".to_string(),
            )
        })?;
        return Ok(Activation {
            monitor_handle: Some(handle),
            ..Activation::default()
        });
    }
    Ok(Activation::default())
}
