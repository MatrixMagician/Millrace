//! The command line. Upstream's `cmdoptions.cpp` is ported by hand, because its rules for values,
//! environment variables and torrent files that look like options are its own.

use std::fmt::Write;

use mr_config::Utf8PathBuf;
use serde::{Deserialize, Serialize};

/// What to do with the torrents on the command line. Sent to a running instance as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddRequest {
    pub sources: Vec<String>,
    pub save_path: String,
    pub stopped: Option<bool>,
    pub seed_mode: bool,
    pub category: String,
    pub sequential: bool,
    pub first_and_last: bool,
    pub skip_dialog: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub help: bool,
    pub version: bool,
    pub confirm_legal_notice: bool,
    /// Only without a graphical interface.
    pub daemon: bool,
    /// Only with a graphical interface.
    pub no_splash: bool,
    pub webui_port: Option<u16>,
    pub torrenting_port: Option<u16>,
    pub profile: Option<Utf8PathBuf>,
    pub configuration: String,
    pub relative_fastresume: bool,
    /// The one option that upstream does not have.
    pub import_profile: Option<Utf8PathBuf>,
    pub add: AddRequest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptionsError(pub String);

impl Options {
    /// `arguments` excludes the program name. The command line overrides the environment.
    pub fn parse(
        arguments: impl IntoIterator<Item = String>,
        environment: impl Fn(&str) -> Option<String>,
        is_graphical: bool,
    ) -> Result<Self, OptionsError> {
        let mut options = Self::from_environment(environment, is_graphical);
        for argument in arguments {
            let is_option = (argument.starts_with("--") && !argument.ends_with(".torrent"))
                || (argument.starts_with('-') && argument.chars().count() == 2);
            if is_option {
                options.apply(&argument, is_graphical)?;
            } else {
                // The running instance may have another working directory.
                let path = std::path::absolute(&argument).ok().filter(|path| path.exists());
                let path = path.and_then(|path| path.into_os_string().into_string().ok());
                options.add.sources.push(path.unwrap_or(argument));
            }
        }
        Ok(options)
    }

    fn from_environment(environment: impl Fn(&str) -> Option<String>, is_graphical: bool) -> Self {
        let text = |name| environment(name).map(|value| unquote(&value).to_owned()).unwrap_or_default();
        let flag = |name| environment(name).is_some_and(|value| parse_bool(&value) == Some(true));
        let choice =
            |name| environment(name).and_then(|value| if value.is_empty() { Some(true) } else { parse_bool(&value) });
        let port = |name| environment(name).and_then(|value| value.parse().ok()).filter(|port| *port > 0);
        let path = |name| Some(text(name)).filter(|path| !path.is_empty()).map(Utf8PathBuf::from);
        Self {
            help: false,
            version: false,
            confirm_legal_notice: flag("QBT_CONFIRM_LEGAL_NOTICE"),
            daemon: !is_graphical && flag("QBT_DAEMON"),
            no_splash: is_graphical && flag("QBT_NO_SPLASH"),
            webui_port: port("QBT_WEBUI_PORT"),
            torrenting_port: port("QBT_TORRENTING_PORT"),
            profile: path("QBT_PROFILE"),
            configuration: text("QBT_CONFIGURATION"),
            relative_fastresume: flag("QBT_RELATIVE_FASTRESUME"),
            import_profile: None,
            add: AddRequest {
                sources: Vec::new(),
                save_path: text("QBT_SAVE_PATH"),
                stopped: choice("QBT_ADD_STOPPED"),
                seed_mode: flag("QBT_SEED_MODE"),
                category: text("QBT_CATEGORY"),
                sequential: flag("QBT_SEQUENTIAL"),
                first_and_last: flag("QBT_FIRST_AND_LAST"),
                skip_dialog: choice("QBT_SKIP_DIALOG"),
            },
        }
    }

    fn apply(&mut self, argument: &str, is_graphical: bool) -> Result<(), OptionsError> {
        let (name, value) = match argument.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (argument, None),
        };
        let unknown = || Err(OptionsError(format!("{argument} is an unknown command line parameter.")));
        let text = || match value {
            Some(value) => Ok(unquote(value)),
            None => Err(OptionsError(format!("Parameter '{name}' must follow syntax '{name}=<value>'"))),
        };
        match name {
            "--webui-port" => self.webui_port = Some(parse_port(name, text()?)?),
            "--torrenting-port" => self.torrenting_port = Some(parse_port(name, text()?)?),
            // An empty path stands for the default profile.
            "--profile" => self.profile = Some(text()?).filter(|path| !path.is_empty()).map(Utf8PathBuf::from),
            "--configuration" => self.configuration = text()?.to_owned(),
            "--save-path" => self.add.save_path = text()?.to_owned(),
            "--category" => self.add.category = text()?.to_owned(),
            "--import-profile" => self.import_profile = Some(text()?.into()),
            "--add-stopped" | "--skip-dialog" => {
                // Upstream does not know these without a value.
                let Some(value) = value else { return unknown() };
                let value = parse_bool(value).ok_or_else(|| {
                    OptionsError(format!("Parameter '{name}' must follow syntax '{name}=<true|false>'"))
                })?;
                if name == "--add-stopped" {
                    self.add.stopped = Some(value)
                } else {
                    self.add.skip_dialog = Some(value)
                }
            }
            _ => {
                let flag = match argument {
                    "-h" | "--help" => &mut self.help,
                    "-v" | "--version" => &mut self.version,
                    "-d" | "--daemon" if !is_graphical => &mut self.daemon,
                    "--no-splash" if is_graphical => &mut self.no_splash,
                    "--confirm-legal-notice" => &mut self.confirm_legal_notice,
                    "--relative-fastresume" => &mut self.relative_fastresume,
                    "--seed-mode" => &mut self.add.seed_mode,
                    "--sequential" => &mut self.add.sequential,
                    "--first-and-last" => &mut self.add.first_and_last,
                    _ => return unknown(),
                };
                *flag = true;
            }
        }
        Ok(())
    }
}

fn parse_bool(text: &str) -> Option<bool> {
    match text {
        "1" => Some(true),
        "0" => Some(false),
        _ if text.eq_ignore_ascii_case("true") => Some(true),
        _ if text.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn parse_port(name: &str, text: &str) -> Result<u16, OptionsError> {
    let number: i32 = text
        .parse()
        .map_err(|_| OptionsError(format!("Parameter '{name}' must follow syntax '{name}=<integer value>'")))?;
    let port = u16::try_from(number).ok().filter(|port| *port > 0);
    port.ok_or_else(|| OptionsError(format!("{name} must specify a valid port (1 to 65535).")))
}

fn unquote(text: &str) -> &str {
    let quoted = ['"', '\''].into_iter().find_map(|quote| text.strip_prefix(quote)?.strip_suffix(quote));
    quoted.unwrap_or(text)
}

pub fn usage(program: &str, is_graphical: bool) -> String {
    const DAEMON: &str = "-d | --daemon";
    const NO_SPLASH: &str = "--no-splash";
    const ROWS: &[(&str, &str)] = &[
        ("-h | --help", "Display this help message and exit"),
        ("-v | --version", "Display program version and exit"),
        ("--confirm-legal-notice", "Confirm the legal notice"),
        ("--webui-port=<port>", "Change the WebUI port"),
        ("--torrenting-port=<port>", "Change the torrenting port"),
        (NO_SPLASH, "Disable splash screen"),
        (DAEMON, "Run in daemon-mode (background)"),
        ("--profile=<dir>", "Store configuration files in <dir>"),
        ("--configuration=<name>", "Store configuration files in directories millrace_<name>"),
        ("--relative-fastresume", "Make file paths in saved torrents relative to the profile directory"),
        ("--import-profile=<dir>", "Copy a qBittorrent profile into a new Millrace profile and exit"),
        ("files or URLs", "Download the torrents passed by the user"),
        ("", ""),
        ("--save-path=<path>", "Torrent save path"),
        ("--add-stopped=<true|false>", "Add torrents as running or stopped"),
        ("--seed-mode", "Seed mode"),
        ("--category=<name>", "Assign torrents to category. If it does not exist, it will be created."),
        ("--sequential", "Download files in sequential order"),
        ("--first-and-last", "Download first and last pieces first"),
        ("--skip-dialog=<true|false>", "Specify whether the \"Add New Torrent\" dialog opens"),
    ];
    let mut text = format!("Usage:\n    {program} [options] [(<filename> | <url>)...]\nOptions:\n");
    let missing = if is_graphical { DAEMON } else { NO_SPLASH };
    for (option, description) in ROWS.iter().filter(|(option, _)| *option != missing) {
        if option.is_empty() {
            text.push_str("\nOptions when adding new torrents:\n");
        } else {
            writeln!(text, "    {option:<28}{description}").expect("writing to a string");
        }
    }
    text.push_str(
        "\nOption values may be supplied via environment variables. For option named 'parameter-name',\n\
         environment variable name is 'QBT_PARAMETER_NAME' (in upper case, '-' replaced with '_').\n\
         To pass flag values, set the variable to '1' or 'TRUE'.\n\
         Command line parameters take precedence over environment variables\n",
    );
    text
}

#[cfg(test)]
mod tests {
    use super::{Options, usage};

    fn parse(arguments: &[&str], environment: &[(&str, &str)]) -> Result<Options, String> {
        let lookup =
            |name: &str| environment.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned());
        parse_for(false, arguments, lookup)
    }

    fn parse_for(
        is_graphical: bool,
        arguments: &[&str],
        environment: impl Fn(&str) -> Option<String>,
    ) -> Result<Options, String> {
        let arguments = arguments.iter().map(|argument| (*argument).to_owned());
        Options::parse(arguments, environment, is_graphical).map_err(|error| error.0)
    }

    #[test]
    fn each_program_has_an_option_of_its_own() {
        let environment = |name: &str| (["QBT_DAEMON", "QBT_NO_SPLASH"].contains(&name)).then(|| "1".to_owned());
        for (is_graphical, own, other) in [(true, "--no-splash", "--daemon"), (false, "--daemon", "--no-splash")] {
            let by_argument = parse_for(is_graphical, &[own], |_| None).unwrap();
            let by_environment = parse_for(is_graphical, &[], environment).unwrap();
            assert_eq!((by_argument.no_splash, by_argument.daemon), (is_graphical, !is_graphical));
            assert_eq!(by_environment, by_argument);
            let error = parse_for(is_graphical, &[other], |_| None).unwrap_err();
            assert_eq!(error, format!("{other} is an unknown command line parameter."));
        }
    }

    #[test]
    fn the_man_pages_of_other_languages_are_about_the_same_programs() {
        let pages = [
            ("millrace", include_str!("../../../dist/man/ru/millrace.1")),
            ("millrace-nox", include_str!("../../../dist/man/ru/millrace-nox.1")),
        ];
        for (program, page) in pages {
            let page = page.replace("\\-", "-");
            assert!(page.contains(&format!("\n.TH {} 1 ", program.to_uppercase())), "{program}");
            assert!(page.contains(&format!("\n.SH НАЗВАНИЕ\n{program} - ")), "{program}");
        }
    }

    #[test]
    fn the_man_pages_name_every_option() {
        let pages = [
            (false, include_str!("../../../dist/man/millrace-nox.1")),
            (true, include_str!("../../../dist/man/millrace.1")),
        ];
        for (is_graphical, page) in pages {
            let page = page.replace("\\-", "-");
            let described: Vec<_> = page
                .split(".TP\n.B ")
                .skip(1)
                .filter_map(|entry| entry.lines().next())
                .filter(|option| option.starts_with('-'))
                .collect();
            let help = usage("millrace", is_graphical);
            let offered: Vec<_> = help
                .lines()
                .filter_map(|line| line.strip_prefix("    -"))
                .map(|line| format!("-{}", line.split("  ").next().unwrap_or(line)))
                .collect();
            assert_eq!(described, offered);
        }
    }

    #[test]
    fn values_and_flags() {
        let options = parse(
            &[
                "--webui-port=81",
                "-d",
                "--save-path='/a b'",
                "--add-stopped=0",
                "--category=x=y",
                "magnet:?a",
                "--b.torrent",
            ],
            &[],
        )
        .unwrap();
        assert_eq!((options.webui_port, options.daemon), (Some(81), true));
        assert_eq!((options.add.save_path.as_str(), options.add.category.as_str()), ("/a b", "x=y"));
        assert_eq!(options.add.stopped, Some(false));
        assert_eq!(parse(&["--profile="], &[]).unwrap().profile, None);
        assert_eq!(options.add.sources, ["magnet:?a", "--b.torrent"]);
    }

    #[test]
    fn the_command_line_overrides_the_environment() {
        let environment =
            [("QBT_WEBUI_PORT", "90"), ("QBT_SEQUENTIAL", "TRUE"), ("QBT_ADD_STOPPED", ""), ("QBT_CATEGORY", "\"c\"")];
        let options = parse(&["--webui-port=91"], &environment).unwrap();
        assert_eq!((options.webui_port, options.add.sequential), (Some(91), true));
        assert_eq!((options.add.stopped, options.add.category.as_str()), (Some(true), "c"));
        assert_eq!(parse(&[], &[("QBT_WEBUI_PORT", "x"), ("QBT_DAEMON", "yes")]).unwrap(), Options::default());
    }

    #[test]
    fn mistakes_get_upstreams_messages() {
        for (argument, message) in [
            ("--nope", "--nope is an unknown command line parameter."),
            ("-x", "-x is an unknown command line parameter."),
            ("--help=1", "--help=1 is an unknown command line parameter."),
            ("--add-stopped", "--add-stopped is an unknown command line parameter."),
            ("--profile", "Parameter '--profile' must follow syntax '--profile=<value>'"),
            ("--webui-port=a", "Parameter '--webui-port' must follow syntax '--webui-port=<integer value>'"),
            ("--webui-port=70000", "--webui-port must specify a valid port (1 to 65535)."),
            ("--skip-dialog=maybe", "Parameter '--skip-dialog' must follow syntax '--skip-dialog=<true|false>'"),
        ] {
            assert_eq!(parse(&[argument], &[]).unwrap_err(), message);
        }
    }

    /// Every option in the generated checklist is understood and documented.
    #[test]
    fn no_upstream_option_is_missing() {
        let checklist = include_str!("../../../docs/parity/7.4-command-line.md");
        for (is_graphical, program) in [(false, "`millrace-nox`"), (true, "`millrace`")] {
            let rows = checklist.lines().filter(|line| line.contains(program) && line.starts_with("- ["));
            let mut count = 0;
            for name in rows.filter_map(|row| row.split('`').nth(1)) {
                assert!(usage("x", is_graphical).contains(name), "{name} is not documented");
                let forms = [name.to_owned(), format!("{name}=1")];
                let is_known = |form: &String| parse_for(is_graphical, &[form], |_| None).is_ok();
                assert!(forms.iter().any(is_known), "{name} is not understood");
                count += 1;
            }
            assert_eq!(count, 16);
        }
    }
}
