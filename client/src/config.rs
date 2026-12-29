//! Load `.env` from the client project and read `TRIES`.

use std::path::{Path, PathBuf};

use crate::errors::ClientError;
use crate::tool_loop::MAX_TURNS;

/// The API key and the try limit for one run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub api_key: String,
    pub tries: usize,
}

/// Load this project's `.env`. Set a variable only when it is unset.
pub fn load_env() -> Result<(), ClientError> {
    let Some(root) = client_root() else {
        return Ok(());
    };
    let env_file = root.join(".env");
    if env_file.is_file() {
        apply_env(&env_file)?;
    }
    Ok(())
}

/// Read `XAI_API_KEY` and `TRIES`.
///
/// A missing key is an empty string. A missing or blank `TRIES` is 4.
pub fn read_config() -> Result<Config, ClientError> {
    let raw = std::env::var("TRIES").unwrap_or_default();
    let raw = raw.trim();
    let raw = if raw.is_empty() {
        MAX_TURNS.to_string()
    } else {
        raw.to_string()
    };
    let tries = raw.parse::<usize>().unwrap_or(0);
    if !(1..=MAX_TURNS).contains(&tries) {
        return Err(ClientError::loop_error(format!(
            "TRIES must be an integer from 1 to {MAX_TURNS}."
        )));
    }
    Ok(Config {
        api_key: std::env::var("XAI_API_KEY").unwrap_or_default(),
        tries,
    })
}

pub(crate) fn apply_env(path: &Path) -> Result<(), ClientError> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        let detail = error
            .raw_os_error()
            .map(|_| error.to_string())
            .unwrap_or_else(|| error.to_string());
        ClientError::model(format!(
            "Could not read {}: {detail}",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(".env")
        ))
    })?;
    for line in text.lines() {
        let stripped = line.trim();
        if stripped.is_empty() || stripped.starts_with('#') || !stripped.contains('=') {
            continue;
        }
        let Some((key, value)) = stripped.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || std::env::var_os(key).is_some() {
            continue;
        }
        let value = value.trim().trim_matches(|c| c == '\'' || c == '"');
        // Safety: the CLI loads `.env` in `main` before it starts the Tokio runtime.
        // Unit tests hold `ENV_LOCK` and do not share the process with other env readers.
        unsafe {
            std::env::set_var(key, value);
        }
    }
    Ok(())
}

fn client_root() -> Option<PathBuf> {
    let mut starts = Vec::new();
    if let Ok(dir) = std::env::current_dir() {
        starts.push(dir);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            starts.push(dir.to_path_buf());
        }
    }
    starts.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    for start in starts {
        if let Some(root) = nearest_client_root(&start) {
            return Some(root);
        }
    }
    None
}

fn nearest_client_root(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(current) = dir {
        let manifest = current.join("Cargo.toml");
        if manifest.is_file() && current.join("src/lib.rs").is_file() {
            if let Ok(text) = std::fs::read_to_string(&manifest) {
                if text.contains("name = \"gateway-client\"") {
                    return Some(current.to_path_buf());
                }
            }
        }
        let nested = current.join("client/Cargo.toml");
        if nested.is_file() {
            return Some(current.join("client"));
        }
        dir = current.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn tries_defaults_to_four_and_rejects_a_higher_value() {
        let _guard = ENV_LOCK.lock().expect("env lock");
        let saved = std::env::var("TRIES").ok();
        unsafe {
            std::env::remove_var("TRIES");
        }
        assert_eq!(read_config().expect("default").tries, 4);
        unsafe {
            std::env::set_var("TRIES", "2");
        }
        assert_eq!(read_config().expect("two").tries, 2);
        unsafe {
            std::env::set_var("TRIES", "5");
        }
        let high = read_config().expect_err("high");
        assert_eq!(high.source(), crate::Source::Loop);
        assert_eq!(high.message(), "TRIES must be an integer from 1 to 4.");
        unsafe {
            std::env::set_var("TRIES", "nope");
        }
        let text = read_config().expect_err("text");
        assert_eq!(text.message(), "TRIES must be an integer from 1 to 4.");
        unsafe {
            match saved {
                Some(value) => std::env::set_var("TRIES", value),
                None => std::env::remove_var("TRIES"),
            }
        }
    }

    #[test]
    fn apply_env_sets_a_variable_only_when_unset() {
        let _guard = ENV_LOCK.lock().expect("env lock");
        let dir = std::env::temp_dir().join(format!(
            "gateway-client-env-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(".env");
        std::fs::write(&path, "GATEWAY_CLIENT_TEST_ENV=from-file\n").expect("write");
        let saved = std::env::var("GATEWAY_CLIENT_TEST_ENV").ok();
        unsafe {
            std::env::remove_var("GATEWAY_CLIENT_TEST_ENV");
        }
        apply_env(&path).expect("apply");
        assert_eq!(
            std::env::var("GATEWAY_CLIENT_TEST_ENV").ok().as_deref(),
            Some("from-file")
        );
        unsafe {
            std::env::set_var("GATEWAY_CLIENT_TEST_ENV", "already-set");
        }
        apply_env(&path).expect("apply again");
        assert_eq!(
            std::env::var("GATEWAY_CLIENT_TEST_ENV").ok().as_deref(),
            Some("already-set")
        );
        unsafe {
            match saved {
                Some(value) => std::env::set_var("GATEWAY_CLIENT_TEST_ENV", value),
                None => std::env::remove_var("GATEWAY_CLIENT_TEST_ENV"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_env_ignores_the_working_directory() {
        let dir = std::env::temp_dir().join(format!(
            "gateway-client-env-cwd-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join(".env"), "XAI_API_KEY=from-cwd\n").expect("write");
        let previous = std::env::current_dir().expect("cwd");
        let saved = std::env::var("XAI_API_KEY").ok();
        std::env::set_current_dir(&dir).expect("chdir");
        let loaded = load_env();
        std::env::set_current_dir(previous).expect("restore cwd");
        let value = std::env::var("XAI_API_KEY").ok();
        let _ = std::fs::remove_dir_all(&dir);
        loaded.expect("load");
        assert_ne!(value.as_deref(), Some("from-cwd"));
        if saved.is_none() {
            assert_ne!(value.as_deref(), Some("from-cwd"));
        }
    }

    #[test]
    fn unreadable_env_file_is_a_model_error() {
        let dir = std::env::temp_dir().join(format!(
            "gateway-client-env-unreadable-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join(".env");
        std::fs::write(&path, "XAI_API_KEY=secret\n").expect("write");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");
            let error = apply_env(&path).expect_err("unreadable");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                .expect("restore");
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(error.source(), crate::Source::Model);
            assert!(error.message().contains(".env"));
            assert!(!error.message().contains("secret"));
        }
        #[cfg(not(unix))]
        {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
