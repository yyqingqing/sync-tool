use std::path::PathBuf;

/// Command-line flags parsed at startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliArgs {
    pub config_path: Option<PathBuf>,
    pub check_config_only: bool,
    pub minimized: bool,
}

impl CliArgs {
    pub fn parse() -> Self {
        Self::parse_from(std::env::args().skip(1))
    }

    pub fn parse_from<I, S>(iter: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut args = iter.into_iter().map(Into::into);
        let mut config_path = None;
        let mut check_config_only = false;
        let mut minimized = false;

        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--config" | "-c" => {
                    if let Some(val) = args.next() {
                        config_path = Some(PathBuf::from(val));
                    }
                }
                "--check-config" => {
                    check_config_only = true;
                }
                "--minimized" => {
                    minimized = true;
                }
                _ => {}
            }
        }

        Self {
            config_path,
            check_config_only,
            minimized,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_check_and_minimized_flags() {
        let parsed = CliArgs::parse_from([
            "--config",
            "D:\\sync\\config.toml",
            "--check-config",
            "--minimized",
        ]);
        assert_eq!(
            parsed.config_path,
            Some(PathBuf::from("D:\\sync\\config.toml"))
        );
        assert!(parsed.check_config_only);
        assert!(parsed.minimized);
    }

    #[test]
    fn defaults_to_normal_interactive_startup() {
        let parsed = CliArgs::parse_from(std::iter::empty::<&str>());
        assert_eq!(parsed.config_path, None);
        assert!(!parsed.check_config_only);
        assert!(!parsed.minimized);
    }
}
