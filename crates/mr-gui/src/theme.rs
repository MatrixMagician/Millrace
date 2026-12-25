//! The colors, icons and style sheet that the user can change. Ported from upstream's `uithemesource.cpp` and
//! `uithemecommon.h`. The style sheet is CSS for GTK, and bundles for Qt do not load.

use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;

use gtk4::gdk::RGBA;
use mr_config::{Utf8Path, Utf8PathBuf};
use serde_json::{Map, Value};

pub const CONFIG_FILE: &str = "config.json";
const STYLE_SHEET: &str = "stylesheet.css";
/// In bytes.
const LARGEST_FILE: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
}

/// The colors that a theme can change, in the order of their names, with their defaults on a light and on a dark
/// background. Those without a default come from the desktop.
pub const COLORS: [(&str, Option<(&str, &str)>); 31] = {
    const ACCENT: Option<(&str, &str)> = Some(("#0969da", "#58a6ff"));
    const DANGER: Option<(&str, &str)> = Some(("#cf222e", "#f85149"));
    const SUCCESS: Option<(&str, &str)> = Some(("#1a7f37", "#3fb950"));
    const YELLOW: Option<(&str, &str)> = Some(("#7d4e00", "#845306"));
    [
        ("Log.BannedPeer", DANGER),
        ("Log.Critical", DANGER),
        ("Log.Info", ACCENT),
        ("Log.Normal", None),
        ("Log.TimeStamp", Some(("#6e7781", "#6e7681"))),
        ("Log.Warning", Some(("#bc4c00", "#db6d28"))),
        ("PiecesBar.Border", None),
        ("PiecesBar.MissingPiece", None),
        ("PiecesBar.PartialPiece", None),
        ("PiecesBar.Piece", None),
        ("ProgressBar", None),
        ("RSS.ReadArticle", None),
        ("RSS.UnreadArticle", None),
        ("TransferList.CheckingDownloading", SUCCESS),
        ("TransferList.CheckingResumeData", SUCCESS),
        ("TransferList.CheckingUploading", SUCCESS),
        ("TransferList.Downloading", SUCCESS),
        ("TransferList.DownloadingMetadata", SUCCESS),
        ("TransferList.Error", DANGER),
        ("TransferList.ForcedDownloading", SUCCESS),
        ("TransferList.ForcedDownloadingMetadata", SUCCESS),
        ("TransferList.ForcedUploading", ACCENT),
        ("TransferList.MissingFiles", DANGER),
        ("TransferList.Moving", SUCCESS),
        ("TransferList.QueuedDownloading", YELLOW),
        ("TransferList.QueuedUploading", YELLOW),
        ("TransferList.StalledDownloading", Some(("#2da44e", "#238636"))),
        ("TransferList.StalledUploading", Some(("#0969da", "#1f6feb"))),
        ("TransferList.StoppedDownloading", Some(("#57606a", "#8b949e"))),
        ("TransferList.StoppedUploading", Some(("#8250df", "#a371f7"))),
        ("TransferList.Uploading", ACCENT),
    ]
};

/// A folder with `config.json` and icons.
struct Source {
    folder: Utf8PathBuf,
    light: HashMap<String, RGBA>,
    dark: HashMap<String, RGBA>,
}

pub struct Theme {
    /// What the user changed in the dialog for the theme.
    own: Source,
    /// The theme from a file of the user, which goes first.
    custom: Option<Source>,
}

impl Theme {
    /// `custom` is the `config.json` of a theme, relative to the folder of the settings. Also returns what to warn of.
    pub fn load(settings_folder: &Utf8Path, custom: Option<&Utf8Path>) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();
        let folder = own_folder(settings_folder);
        let config = read_config(&folder, "Failed to load default theme colors.", &mut warnings);
        let own = Source {
            light: read_colors(&config, "colors.light", &mut warnings),
            dark: read_colors(&config, "colors.dark", &mut warnings),
            folder,
        };
        let custom = custom.and_then(|path| {
            let path = settings_folder.join(path);
            let Some(folder) = path.parent().filter(|_| path.file_name() == Some(CONFIG_FILE)) else {
                warnings.push(format!("Failed to load UI theme from file: \"{path}\""));
                return None;
            };
            let config = read_config(folder, "Failed to load custom theme colors.", &mut warnings);
            Some(Source {
                light: read_colors(&config, "colors", &mut warnings),
                dark: read_colors(&config, "colors.dark", &mut warnings),
                folder: folder.to_owned(),
            })
        });
        (Self { own, custom }, warnings)
    }

    /// Nothing for a color that is as the program has it. The names that start with `Palette.` only have a color in the
    /// theme from a file.
    pub fn changed_color(&self, id: &str, mode: Mode) -> Option<RGBA> {
        let custom = self.custom.as_ref().and_then(|theme| {
            let dark = theme.dark.get(id).filter(|_| mode == Mode::Dark);
            dark.or_else(|| theme.light.get(id)).copied()
        });
        custom.or_else(|| self.own_change(id, mode))
    }

    /// The color without the theme from a file, as the dialog shows it.
    pub fn own_color(&self, id: &str, mode: Mode) -> Option<RGBA> {
        self.own_change(id, mode).or_else(|| default_color(id, mode))
    }

    fn own_change(&self, id: &str, mode: Mode) -> Option<RGBA> {
        // Only known names count here, and none of the palette.
        COLORS.iter().find(|(name, _)| *name == id)?;
        let own = match mode {
            Mode::Light => &self.own.light,
            Mode::Dark => &self.own.dark,
        };
        own.get(id).copied()
    }

    /// The file that takes the place of an icon of the program.
    pub fn icon(&self, id: &str, mode: Mode) -> Option<Utf8PathBuf> {
        let custom = self.custom.as_ref().and_then(|theme| {
            let icons = theme.folder.join("icons");
            let dark = (mode == Mode::Dark).then(|| find_icon(&icons.join("dark"), id)).flatten();
            dark.or_else(|| find_icon(&icons, id))
        });
        custom.or_else(|| self.own_icon(id, mode))
    }

    /// The same without the theme from a file, as the dialog shows it.
    pub fn own_icon(&self, id: &str, mode: Mode) -> Option<Utf8PathBuf> {
        find_icon(&self.own.folder.join(icon_folder(mode)), id)
    }

    /// The style sheet of the theme from a file. Addresses in it are relative to its folder.
    pub fn style_sheet(&self) -> Option<Utf8PathBuf> {
        self.custom.as_ref().map(|theme| theme.folder.join(STYLE_SHEET)).filter(|path| path.is_file())
    }
}

/// Nothing if the desktop decides.
pub fn default_color(id: &str, mode: Mode) -> Option<RGBA> {
    let (light, dark) = COLORS.iter().find(|(name, _)| *name == id)?.1?;
    parse_color(if mode == Mode::Light { light } else { dark })
}

/// Where the changes of the user are.
pub fn own_folder(settings_folder: &Utf8Path) -> Utf8PathBuf {
    settings_folder.join("themes/default")
}

/// The place of the changed icons in the folder of the user.
pub fn icon_folder(mode: Mode) -> &'static str {
    match mode {
        Mode::Light => "icons/light",
        Mode::Dark => "icons/dark",
    }
}

/// Unlike GTK, Qt has the opacity in front: `#aarrggbb`.
pub fn parse_color(text: &str) -> Option<RGBA> {
    match text.strip_prefix('#') {
        Some(digits) if digits.len() == 8 && digits.is_ascii() => {
            RGBA::parse(format!("#{}{}", &digits[2..], &digits[..2])).ok()
        }
        // GTK reads four digits as a color with its opacity, and Qt does not know them.
        Some(digits) if digits.len() == 4 => None,
        _ => RGBA::parse(text).ok(),
    }
}

fn find_icon(folder: &Utf8Path, id: &str) -> Option<Utf8PathBuf> {
    ["svg", "png"].map(|kind| folder.join(format!("{id}.{kind}"))).into_iter().find(|path| path.exists())
}

/// Empty if there is no such file.
fn read_config(folder: &Utf8Path, failure: &str, warnings: &mut Vec<String>) -> Map<String, Value> {
    let path = folder.join(CONFIG_FILE);
    let text = match fs::metadata(&path) {
        Ok(file) if file.len() > LARGEST_FILE => Err(format!("The file is too large. File: \"{path}\"")),
        Ok(_) => fs::read(&path).map_err(|error| format!("{error}. File: \"{path}\"")),
        Err(error) if error.kind() == ErrorKind::NotFound => return Map::new(),
        Err(error) => Err(format!("{error}. File: \"{path}\"")),
    };
    let warning = match text {
        Ok(text) if text.is_empty() => return Map::new(),
        Ok(text) => match serde_json::from_slice(&text) {
            Ok(Value::Object(config)) => return config,
            Ok(_) => {
                "UI Theme configuration file has invalid format. Reason: Root JSON value is not an object".to_owned()
            }
            Err(error) => format!("Couldn't parse UI Theme configuration file. Reason: {error}"),
        },
        Err(reason) => format!("{failure} {reason}"),
    };
    warnings.push(warning);
    Map::new()
}

fn read_colors(config: &Map<String, Value>, key: &str, warnings: &mut Vec<String>) -> HashMap<String, RGBA> {
    let mut colors = HashMap::new();
    for (id, value) in config.get(key).and_then(Value::as_object).into_iter().flatten() {
        match value.as_str().and_then(parse_color) {
            Some(color) => drop(colors.insert(id.clone(), color)),
            None => warnings.push(format!("Invalid color for ID \"{id}\" is provided by theme")),
        }
    }
    colors
}

#[cfg(test)]
mod tests {
    use std::fs;

    use gtk4::gdk::RGBA;
    use mr_config::{Utf8Path, Utf8PathBuf};

    use super::{COLORS, Mode, Theme, default_color, parse_color};

    fn color(theme: &Theme, id: &str, mode: Mode) -> Option<RGBA> {
        theme.changed_color(id, mode).or_else(|| default_color(id, mode))
    }

    fn write(folder: &Utf8Path, name: &str, text: &str) {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn folder() -> (tempfile::TempDir, Utf8PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::try_from(folder.path().to_owned()).unwrap();
        (folder, path)
    }

    #[test]
    fn colors_have_the_form_of_qt() {
        assert_eq!(parse_color("#80ff0000"), Some(RGBA::new(1.0, 0.0, 0.0, 128.0 / 255.0)));
        assert_eq!(parse_color("#f00"), parse_color("red"));
        assert_eq!([parse_color(""), parse_color("#1234"), parse_color("nonsense")], [None; 3]);
        assert!(COLORS.is_sorted_by_key(|(id, _)| *id));
        assert!(
            COLORS
                .iter()
                .filter_map(|(_, colors)| *colors)
                .all(|(light, dark)| { parse_color(light).is_some() && parse_color(dark).is_some() })
        );
    }

    #[test]
    fn a_theme_goes_before_the_changes_of_the_user() {
        let (_guard, folder) = folder();
        let own = r##"{"version": 2, "colors.light": {"Log.Info": "#111111", "Log.Normal": "#222222", "Palette.Window": "#333333"},
            "colors.dark": {"Log.Info": "#444444"}}"##;
        write(&folder, "themes/default/config.json", own);
        write(
            &folder,
            "mine/config.json",
            r##"{"colors": {"Log.Info": "#555555", "Palette.Window": "#666666"},
            "colors.dark": {"Log.Critical": "#777777"}}"##,
        );
        let hex = |theme: &Theme, id, mode| color(theme, id, mode).map(|color| color.to_string());
        let expected = |text| parse_color(text).map(|color| color.to_string());

        let (theme, warnings) = Theme::load(&folder, None);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(hex(&theme, "Log.Info", Mode::Light), expected("#111111"));
        assert_eq!(hex(&theme, "Log.Info", Mode::Dark), expected("#444444"));
        assert_eq!(hex(&theme, "Log.Critical", Mode::Dark), expected("#f85149"));
        assert_eq!(hex(&theme, "Log.Normal", Mode::Dark), None);
        // The palette is only for themes from a file.
        assert_eq!(hex(&theme, "Palette.Window", Mode::Light), None);

        let (theme, warnings) = Theme::load(&folder, Some("mine/config.json".into()));
        assert!(warnings.is_empty(), "{warnings:?}");
        // The colors of a theme are for both backgrounds, unless it has others for the dark one.
        assert_eq!(hex(&theme, "Log.Info", Mode::Dark), expected("#555555"));
        assert_eq!(hex(&theme, "Log.Critical", Mode::Dark), expected("#777777"));
        assert_eq!(hex(&theme, "Log.Critical", Mode::Light), expected("#cf222e"));
        assert_eq!(hex(&theme, "Log.Normal", Mode::Light), expected("#222222"));
        assert_eq!(hex(&theme, "Palette.Window", Mode::Dark), expected("#666666"));
    }

    #[test]
    fn icons_come_from_the_first_folder_that_has_them() {
        let (_guard, folder) = folder();
        for name in
            ["default/icons/light/a.png", "default/icons/dark/b.svg", "mine/icons/a.svg", "mine/icons/dark/a.png"]
        {
            write(&folder.join("themes"), name, "");
        }
        write(&folder, "themes/mine/config.json", "");
        let icon = |theme: &Theme, id, mode| {
            theme.icon(id, mode).map(|path| path.strip_prefix(folder.join("themes")).unwrap().to_string())
        };
        let (theme, _) = Theme::load(&folder, None);
        assert_eq!(icon(&theme, "a", Mode::Light).as_deref(), Some("default/icons/light/a.png"));
        assert_eq!(icon(&theme, "a", Mode::Dark), None);
        let (theme, warnings) = Theme::load(&folder, Some(&folder.join("themes/mine/config.json")));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(icon(&theme, "a", Mode::Light).as_deref(), Some("mine/icons/a.svg"));
        assert_eq!(icon(&theme, "a", Mode::Dark).as_deref(), Some("mine/icons/dark/a.png"));
        assert_eq!(icon(&theme, "b", Mode::Dark).as_deref(), Some("default/icons/dark/b.svg"));
        assert_eq!(theme.style_sheet(), None);
        write(&folder, "themes/mine/stylesheet.css", "");
        assert!(theme.style_sheet().is_some());
    }

    #[test]
    fn broken_themes_are_told() {
        let (_guard, folder) = folder();
        write(&folder, "themes/default/config.json", "[]");
        write(&folder, "mine/config.json", r#"{"colors": {"Log.Info": "nonsense", "Log.Normal": 7}}"#);
        let (theme, warnings) = Theme::load(&folder, Some("mine/config.json".into()));
        assert_eq!(
            warnings,
            [
                "UI Theme configuration file has invalid format. Reason: Root JSON value is not an object",
                "Invalid color for ID \"Log.Info\" is provided by theme",
                "Invalid color for ID \"Log.Normal\" is provided by theme",
            ]
        );
        assert_eq!(color(&theme, "Log.Info", Mode::Light), parse_color("#0969da"));

        write(&folder, "themes/default/config.json", "{");
        let (_, warnings) = Theme::load(&folder, Some("old.qbtheme".into()));
        assert!(warnings[0].starts_with("Couldn't parse UI Theme configuration file. Reason: "), "{warnings:?}");
        assert_eq!(warnings[1], format!("Failed to load UI theme from file: \"{folder}/old.qbtheme\""));
    }
}
