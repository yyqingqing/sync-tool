use std::path::PathBuf;

/// Command-line flags parsed at startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliArgs {
    pub config_path: Option<PathBuf>,
    pub check_config_only: bool,
    pub minimized: bool,
}

impl CliArgs {
    pub fn try_parse() -> Result<Self, String> {
        Self::try_parse_from(std::env::args().skip(1))
    }

    pub fn try_parse_from<I, S>(iter: I) -> Result<Self, String>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut args = iter.into_iter().map(Into::into);
        let mut config_path = None;
        let mut check_config_only = false;
        let mut minimized = false;

        while let Some(arg) = args.next() {
            if let Some(val) = arg
                .strip_prefix("--config=")
                .or_else(|| arg.strip_prefix("-c="))
            {
                let trimmed = val.trim();
                if trimmed.is_empty() {
                    return Err("--config= 缺少配置文件路径".to_string());
                }
                config_path = Some(PathBuf::from(trimmed));
                continue;
            }

            match arg.as_str() {
                "--config" | "-c" => {
                    let Some(val) = args.next() else {
                        return Err(format!("{arg} 缺少配置文件路径参数"));
                    };
                    let trimmed = val.trim();
                    if trimmed.is_empty() || is_known_flag(trimmed) {
                        return Err(format!("{arg} 后缺少有效的配置文件路径（收到: {val}）"));
                    }
                    config_path = Some(PathBuf::from(trimmed));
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

        Ok(Self {
            config_path,
            check_config_only,
            minimized,
        })
    }
}

fn is_known_flag(token: &str) -> bool {
    matches!(token, "--config" | "-c" | "--check-config" | "--minimized")
        || token.starts_with("--config=")
        || token.starts_with("-c=")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_check_and_minimized_flags() {
        let parsed = CliArgs::try_parse_from([
            "--config",
            "D:\\sync\\config.toml",
            "--check-config",
            "--minimized",
        ])
        .expect("valid flags");
        assert_eq!(
            parsed.config_path,
            Some(PathBuf::from("D:\\sync\\config.toml"))
        );
        assert!(parsed.check_config_only);
        assert!(parsed.minimized);
    }

    #[test]
    fn parses_equals_syntax_and_rejects_missing_or_swallowed_config_value() {
        let eq = CliArgs::try_parse_from(["--config=E:\\custom\\config.toml", "--minimized"])
            .expect("equals syntax");
        assert_eq!(
            eq.config_path,
            Some(PathBuf::from("E:\\custom\\config.toml"))
        );
        assert!(eq.minimized);

        let short_eq =
            CliArgs::try_parse_from(["-c=E:\\short\\config.toml"]).expect("short equals syntax");
        assert_eq!(
            short_eq.config_path,
            Some(PathBuf::from("E:\\short\\config.toml"))
        );

        assert!(CliArgs::try_parse_from(["--config"]).is_err());
        assert!(CliArgs::try_parse_from(["--config", "--minimized"]).is_err());
        assert!(CliArgs::try_parse_from(["--config="]).is_err());
    }

    #[test]
    fn defaults_to_normal_interactive_startup() {
        let parsed = CliArgs::try_parse_from(std::iter::empty::<&str>()).expect("empty args");
        assert_eq!(parsed.config_path, None);
        assert!(!parsed.check_config_only);
        assert!(!parsed.minimized);
    }
}
