use std::path::PathBuf;

use serde::Deserialize;

#[derive(Debug, Default, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub github: GithubConfig,
}

// spec: WEB#configuration
#[derive(Debug, Default, Deserialize)]
pub struct GithubConfig {
    /// A file holding the token each request to GitHub authenticates with.
    pub token_file: Option<PathBuf>,
}

impl GithubConfig {
    /// The token, read from `token_file` with surrounding whitespace removed,
    /// or none where no file is set. An unreadable file or an empty token is
    /// an error, so a misconfigured token stops startup rather than leaving
    /// requests unauthenticated.
    // spec: WEB#configuration
    pub fn token(&self) -> Result<Option<String>, ConfigError> {
        let Some(path) = &self.token_file else {
            return Ok(None);
        };
        let raw = std::fs::read_to_string(path)
            .map_err(|e| ConfigError(format!("read GitHub token file {}: {e}", path.display())))?;
        let token = raw.trim();
        if token.is_empty() {
            return Err(ConfigError(format!(
                "GitHub token file {} holds no token",
                path.display()
            )));
        }
        Ok(Some(token.to_owned()))
    }
}

#[derive(Debug, Deserialize)]
pub struct AuthConfig {
    pub password_hash: Option<String>,
    #[expect(dead_code, reason = "reserved for future signed-token support")]
    pub session_secret: Option<String>,
    /// Lifetime of long-lived session tokens in seconds. Default 86400 (1 day).
    #[serde(default = "default_session_lifetime")]
    pub session_lifetime_secs: u64,
}

// The serde field default only applies while deserialising an `[auth]` table;
// a config with no `[auth]` section (or no config file at all) goes through
// `Default` instead, which must agree or sessions get a zero lifetime.
impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            password_hash: None,
            session_secret: None,
            session_lifetime_secs: default_session_lifetime(),
        }
    }
}

fn default_session_lifetime() -> u64 {
    86400
}

impl Config {
    pub fn from_file(path: &std::path::Path) -> Result<Self, ConfigError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| ConfigError(format!("read {}: {e}", path.display())))?;
        toml::from_str(&raw).map_err(|e| ConfigError(format!("parse {}: {e}", path.display())))
    }
}

#[derive(Debug)]
pub struct ConfigError(pub String);

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    fn write_config(contents: &str) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(contents.as_bytes()).unwrap();
        file
    }

    #[test]
    fn auth_section_without_lifetime_uses_default() {
        let file = write_config("[auth]\n");
        let config = Config::from_file(file.path()).unwrap();
        assert_eq!(config.auth.password_hash, None);
        assert_eq!(config.auth.session_lifetime_secs, 86400);
    }

    #[test]
    fn missing_auth_section_uses_default_lifetime() {
        let file = write_config("");
        let config = Config::from_file(file.path()).unwrap();
        assert_eq!(config.auth.session_lifetime_secs, 86400);
    }

    #[test]
    fn default_config_uses_default_lifetime() {
        let config = Config::default();
        assert_eq!(config.auth.session_lifetime_secs, 86400);
    }

    #[test]
    fn auth_section_parses_all_fields() {
        let file = write_config(
            r#"
            [auth]
            password_hash = "$argon2id$stub"
            session_lifetime_secs = 3600
            "#,
        );
        let config = Config::from_file(file.path()).unwrap();
        assert_eq!(config.auth.password_hash.as_deref(), Some("$argon2id$stub"));
        assert_eq!(config.auth.session_lifetime_secs, 3600);
    }

    #[test]
    fn invalid_toml_reports_path_in_error() {
        let file = write_config("[auth\nbroken");
        let err = Config::from_file(file.path()).unwrap_err();
        assert!(
            err.0.contains("parse") && err.0.contains(&file.path().display().to_string()),
            "got: {err}"
        );
    }

    // spec: WEB#configuration
    #[test]
    fn a_missing_github_table_means_no_token() {
        let file = write_config("[auth]\n");
        let config = Config::from_file(file.path()).unwrap();
        assert_eq!(config.github.token().unwrap(), None);
    }

    // spec: WEB#configuration
    #[test]
    fn the_github_token_is_trimmed() {
        let token = write_config("  ghp_abc\n\n");
        let file = write_config(&format!(
            "[github]\ntoken_file = {:?}\n",
            token.path().display().to_string()
        ));
        let config = Config::from_file(file.path()).unwrap();
        assert_eq!(config.github.token().unwrap().as_deref(), Some("ghp_abc"));
    }

    // spec: WEB#configuration
    #[test]
    fn an_unreadable_or_empty_token_file_is_an_error() {
        let empty = write_config(" \n");
        let config = GithubConfig {
            token_file: Some(empty.path().to_owned()),
        };
        assert!(config.token().unwrap_err().0.contains("holds no token"));
        let config = GithubConfig {
            token_file: Some(PathBuf::from("/nonexistent/github-token")),
        };
        assert!(
            config
                .token()
                .unwrap_err()
                .0
                .starts_with("read GitHub token file")
        );
    }

    #[test]
    fn missing_file_reports_read_error() {
        let err =
            Config::from_file(std::path::Path::new("/nonexistent/seedling-web.toml")).unwrap_err();
        assert!(err.0.starts_with("read "), "got: {err}");
    }
}
