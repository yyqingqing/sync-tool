use std::path::PathBuf;

/// Command-line flags parsed at startup.
#[derive(Debug, Clone, Default)]
pub struct CliArgs {
    pub config_path: Option<PathBuf>,
    pub check_config_only: bool,
}

impl CliArgs {
    pub fn parse() -> Self {
        let mut args = std::env::args().skip(1);
        let mut config_path = None;
        let mut check_config_only = false;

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
                _ => {}
            }
        }

        Self {
            config_path,
            check_config_only,
        }
    }
}
