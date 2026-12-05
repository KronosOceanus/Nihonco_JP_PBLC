use std::fs;
use std::io;
use std::path::Path;

use nihonco_core::dto::{AppConfig, AvatarConfig};
use nihonco_core::{CoreError, CoreResult};

use super::{config_lock_error, AppState};

pub(super) const DEFAULT_AVATAR_FRAME_RATES: [u32; 2] = [60, 60];

impl AppState {
    pub fn avatar_frame_rates(&self) -> CoreResult<[u32; 2]> {
        Ok(*self.avatar_frame_rates.lock().map_err(config_lock_error)?)
    }

    pub fn save_avatar_frame_rates(&self, active: u32, idle: u32) -> CoreResult<[u32; 2]> {
        let rates = [active, idle];
        if !supported_avatar_frame_rates(rates) {
            return Err(CoreError::InvalidInput("不支持的 Live2D 帧率".into()));
        }
        let mut current = self.avatar_frame_rates.lock().map_err(config_lock_error)?;
        let path = &self.avatar_frame_rates_path;
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        if let Err(error) =
            fs::write(&temp, format!("{active} {idle}\n")).and_then(|()| fs::rename(&temp, path))
        {
            let _ = fs::remove_file(&temp);
            return Err(error.into());
        }
        *current = rates;
        Ok(rates)
    }

    pub(crate) fn edit_avatar(
        &self,
        edit: impl FnOnce(&mut AvatarConfig),
    ) -> CoreResult<AppConfig> {
        self.write_config(|config| {
            edit(&mut config.avatar);
            Ok(())
        })
    }

    pub fn reset_avatar_offset(&self) -> CoreResult<AppConfig> {
        self.write_config(|config| {
            config.avatar.offset_y = 0.0;
            Ok(())
        })
    }
}

fn supported_avatar_frame_rates(rates: [u32; 2]) -> bool {
    rates
        .into_iter()
        .all(|rate| matches!(rate, 0 | 30 | 60 | 90 | 120 | 144 | 165 | 240))
}

pub(super) fn load_avatar_frame_rates(path: &Path) -> io::Result<[u32; 2]> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(DEFAULT_AVATAR_FRAME_RATES)
        }
        Err(error) => return Err(error),
    };
    let parse = || {
        let mut values = text.split_whitespace();
        let rates = [values.next()?.parse().ok()?, values.next()?.parse().ok()?];
        (values.next().is_none() && supported_avatar_frame_rates(rates)).then_some(rates)
    };
    parse().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid Live2D frame rates"))
}
