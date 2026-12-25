//! Tests of the window that hides in the notification area and that can be locked.

use super::*;

const CLOSES: &str = "Preferences/General/CloseToTray";
const MINIMIZES: &str = "Preferences/General/MinimizeToTray";
const LOCKED: &str = "Locking/locked";
const PASSWORD: &str = "Locking/password_PBKDF2";
const ASKING: &str = "UI lock password";
const REMINDER: &str = "This behavior can be changed in the settings. You won't be reminded again.";

type Sent = Rc<RefCell<Vec<Asked>>>;

fn open(settings: &Arc<SettingsStore>, has_tray: bool) -> (MainWindow, Sent) {
    let commands = Sent::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(settings), session, move |command| sent.borrow_mut().push(command));
    main.set_tray(has_tray);
    main.start();
    (main, commands)
}

/// Takes the window from the screen, as a window manager does to minimize it.
fn minimize(title: &str) -> Outcome {
    const SCRIPT: &str = r#"
import ctypes, sys
from ctypes import byref, c_char_p, c_int, c_uint, c_ulong, c_void_p, POINTER
x = ctypes.CDLL("libX11.so.6")
x.XOpenDisplay.restype = c_void_p
x.XDefaultRootWindow.argtypes, x.XDefaultRootWindow.restype = [c_void_p], c_ulong
x.XQueryTree.argtypes = [c_void_p, c_ulong, POINTER(c_ulong), POINTER(c_ulong), POINTER(POINTER(c_ulong)), POINTER(c_uint)]
x.XFetchName.argtypes = [c_void_p, c_ulong, POINTER(c_char_p)]
x.XUnmapWindow.argtypes = [c_void_p, c_ulong]
x.XSync.argtypes = [c_void_p, c_int]
display = x.XOpenDisplay(None)
root, parent, children, count = c_ulong(), c_ulong(), POINTER(c_ulong)(), c_uint()
x.XQueryTree(display, x.XDefaultRootWindow(display), byref(root), byref(parent), byref(children), byref(count))
found = 0
for window in children[:count.value]:
    name = c_char_p()
    if x.XFetchName(display, window, byref(name)) and name.value.decode() == sys.argv[1]:
        x.XUnmapWindow(display, window)
        found += 1
x.XSync(display, 0)
sys.exit(found != 1)
"#;
    let status = Command::new("python3").args(["-c", SCRIPT, title]).status()?;
    if status.success() { Ok(()) } else { Err(format!("no single window {title}").into()) }
}

fn wait_visible(main: &MainWindow, is_visible: bool) -> Result<(), String> {
    wait_for("the window to change", || (main.window.is_visible() == is_visible).then_some(()))
}

pub fn the_window_hides_in_the_notification_area() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let (main, commands) = open(&settings, true);
    pause()?;
    assert!(main.window.is_visible());

    // To close the window only hides it, and the user hears of that once.
    let news = |title: &'static str| vec![Asked::Notify(title.into(), REMINDER.into())];
    for expected in [news("Millrace is closed to tray"), Vec::new()] {
        main.window.close();
        assert!(!main.window.is_visible());
        assert_eq!(commands.take(), expected);
        main.run("toggle-visibility");
        assert!(main.window.is_visible());
    }
    assert!(settings.get("Preferences/General/CloseToTrayNotified", false));
    main.run("toggle-visibility");
    assert!(!main.window.is_visible());
    main.activate();
    assert!(main.window.is_visible());
    settings.set(CLOSES, &false);
    main.window.close();
    assert_eq!((commands.take(), main.window.is_visible()), (vec![Asked::Quit], true));
    settings.set(CLOSES, &true);
    main.set_tray(false);
    main.window.close();
    assert_eq!((commands.take(), main.window.is_visible()), (vec![Asked::Quit], true));

    // The same for minimizing, which is off at first. An open dialog keeps the window in the task bar.
    let title = main.window.title().ok_or("no title")?;
    let minimize_and_return = |hides: bool| -> Outcome {
        pause()?;
        minimize(&title)?;
        if hides {
            wait_visible(&main, false)?;
        } else {
            pause()?;
            assert!(main.window.is_visible());
        }
        main.window.set_visible(false);
        main.activate();
        Ok(())
    };
    minimize_and_return(false)?;
    main.set_tray(true);
    minimize_and_return(false)?;
    settings.set(MINIMIZES, &true);
    main.run("speed-limits");
    let modal = wait_for("the dialog", || dialog("Global Speed Limits"))?;
    minimize_and_return(false)?;
    modal.destroy();
    assert!(commands.take().is_empty());
    for expected in [news("Millrace is minimized to tray"), Vec::new()] {
        minimize_and_return(true)?;
        assert_eq!(commands.take(), expected);
    }
    assert!(settings.get("Preferences/General/MinimizeToTrayNotified", false));
    main.window.destroy();

    // How it starts. Without an icon it always shows, as another test checks.
    for (state, minimizes, is_visible) in
        [("Normal", true, true), ("Hidden", false, false), ("Minimized", false, true), ("Minimized", true, false)]
    {
        settings.set("GUI/StartUpWindowState", &state.to_owned());
        settings.set(MINIMIZES, &minimizes);
        let (main, _) = open(&settings, true);
        pause()?;
        assert_eq!(main.window.is_visible(), is_visible, "{state}, {minimizes}");
        main.window.destroy();
    }
    Ok(())
}

fn answer(password: &str, button: &str) -> Outcome {
    let asking = wait_for(ASKING, || dialog(ASKING))?;
    find::<gtk4::PasswordEntry>(asking.upcast_ref(), &|_| true).ok_or("no entry")?.set_text(password);
    click(&asking, button)?;
    Ok(wait_for("the end of the question", || dialog(ASKING).is_none().then_some(()))?)
}

pub fn the_window_can_be_locked() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let has_password = || !settings.get(PASSWORD, Vec::<u8>::new()).is_empty();
    let (main, commands) = open(&settings, true);
    pause()?;
    let bar = find::<gtk4::PopoverMenuBar>(main.window.upcast_ref(), &|_| true).ok_or("no menu bar")?;
    let menu = bar.menu_model().ok_or("no menu")?;
    let is_lock = |button: &Button| button.action_name().as_deref() == Some("win.lock");
    let lock = find::<Button>(main.window.upcast_ref(), &is_lock).ok_or("no button")?;

    // The first time it needs a password. One that is too short does not lock.
    assert!(lock.is_mapped() && lock.is_sensitive());
    lock.emit_clicked();
    answer("ab", "OK")?;
    dismiss("The password must be at least 3 characters long")?;
    lock.emit_clicked();
    answer("abc", "Cancel")?;
    assert!(main.window.is_visible() && !main.is_locked() && !has_password());
    lock.emit_clicked();
    answer("abc", "OK")?;
    assert!(!main.window.is_visible() && main.is_locked() && settings.get(LOCKED, false) && has_password());

    // Neither the icon nor another start of the program shows it without the password, and it does not end.
    main.run("toggle-visibility");
    answer("wrong", "OK")?;
    dismiss("The password is invalid")?;
    main.activate();
    answer("abc", "Cancel")?;
    main.run("quit");
    answer("wrong", "OK")?;
    dismiss("The password is invalid")?;
    assert!(!main.window.is_visible() && main.is_locked() && commands.take().is_empty());
    main.window.destroy();

    // The lock outlasts the program.
    let (locked, commands) = open(&settings, true);
    pause()?;
    assert!(!locked.window.is_visible() && locked.is_locked());
    locked.run("quit");
    answer("abc", "OK")?;
    assert_eq!(commands.take(), [Asked::Quit]);
    assert!(!locked.is_locked() && !settings.get(LOCKED, true));
    locked.activate();
    assert!(locked.window.is_visible());
    locked.window.destroy();

    let (main, _) = open(&settings, true);
    pause()?;
    let old = settings.get(PASSWORD, Vec::<u8>::new());
    choose_entry(&menu, &main.window, "_Set Password")?;
    answer("another", "OK")?;
    assert!(settings.get(PASSWORD, Vec::<u8>::new()) != old && main.window.is_visible());
    // With a password it locks at once, and the new one counts.
    main.run("lock");
    assert!(!main.window.is_visible());
    main.activate();
    answer("another", "OK")?;
    assert!(main.window.is_visible());
    for (button, remains) in [("No", true), ("Yes", false)] {
        choose_entry(&menu, &main.window, "_Clear Password")?;
        let question = "Are you sure you want to clear the password?";
        click(&wait_for("the question", || window_with(question))?, button)?;
        pause()?;
        assert_eq!(has_password(), remains, "{button}");
    }

    // A window that could not come back cannot be locked.
    main.set_tray(false);
    main.run("lock");
    pause()?;
    assert!(main.window.is_visible() && dialog(ASKING).is_none());
    let lock = find::<Button>(main.window.upcast_ref(), &is_lock).ok_or("no button")?;
    assert!(!lock.is_mapped());
    main.window.destroy();
    Ok(())
}
