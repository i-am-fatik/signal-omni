mod command;
mod daemon;
#[cfg(test)]
mod fixture;
mod fork_record;
mod omni;

use std::env::{self, VarError};
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use crate::daemon::Daemon;
use crate::fork_record::ForkRecord;
use crate::omni::{Omni, Settings};

fn main() -> Result<()> {
    let settings = Settings {
        account: env::var("OMNI_ACCOUNT")
            .context("set OMNI_ACCOUNT to the service account's Account Key")?
            .parse()
            .context("OMNI_ACCOUNT is not an Account Key")?,
        allow_nested_forks: switched_on(env::var("OMNI_ALLOW_NESTED_FORKS"))
            .context("OMNI_ALLOW_NESTED_FORKS")?,
        close_idle_forks: switched_on(env::var("OMNI_CLOSE_IDLE_FORKS"))
            .context("OMNI_CLOSE_IDLE_FORKS")?,
        fork_pictures: switched_on(env::var("OMNI_FORK_PICTURES")).context("OMNI_FORK_PICTURES")?,
    };
    let socket = env::var_os("OMNI_SOCKET").map_or_else(default_socket, PathBuf::from);
    let fork_record_file = env::var_os("OMNI_FORKS")
        .map(PathBuf::from)
        .context("set OMNI_FORKS to the file that records the forks")?;
    let record = ForkRecord::load(&fork_record_file)?;
    let daemon = Daemon::connect(&socket)?;
    Omni::new(daemon, record, settings).run()
}

fn switched_on(setting: Result<String, VarError>) -> Result<bool> {
    match setting {
        Ok(value) if value == "1" => Ok(true),
        Err(VarError::NotPresent) => Ok(false),
        _ => bail!("set it to 1 to turn it on, or leave it unset"),
    }
}

fn default_socket() -> PathBuf {
    env::var_os("XDG_RUNTIME_DIR")
        .map_or_else(env::temp_dir, PathBuf::from)
        .join("signal-cli")
        .join("socket")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_is_on_at_1_and_off_when_unset() {
        assert!(switched_on(Ok("1".to_owned())).unwrap());
        assert!(!switched_on(Err(VarError::NotPresent)).unwrap());
        assert!(switched_on(Ok("yes".to_owned())).is_err());
    }
}
