//! The window and its messages.

mod app;
mod files;
mod fonts;
mod instead;
mod page;
mod paint;
mod panel;
mod register;
mod system;
mod update;

use app::{App, Command, Part};
use instead::Waiting;
use notepad_rs::{
    document::Kind,
    notepad::{self, Note},
    search::Step,
    session::{Session, Store},
};
use std::{
    cell::{Cell, RefCell},
    ffi::{OsStr, OsString},
    hash::{DefaultHasher, Hash, Hasher},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    sync::mpsc::{Receiver, channel},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{DataExchange::COPYDATASTRUCT, LibraryLoader::GetModuleHandleW, Threading::*},
        UI::{
            Controls::WM_MOUSELEAVE,
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            Input::{Ime::*, KeyboardAndMouse::*},
            Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP},
            WindowsAndMessaging::*,
        },
    },
    core::*,
};

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Files that wait for `app::GIVEN`.
    static GIVEN: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    /// The answer of the thread that looks for the notes of the Windows Notepad.
    static NOTES: RefCell<Option<Receiver<Vec<Note>>>> = const { RefCell::new(None) };
    /// The window is about to end, and takes no more files.
    static CLOSING: Cell<bool> = const { Cell::new(false) };
    /// What had the keyboard when the window was last in use.
    static FOCUS: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
}

/// Runs with the state of the window. None when it is in use further up, by a message that Windows
/// sent in the middle of another one.
fn with<R>(run: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(run))
}

/// Unsaved text and the open tabs. NOTEPAD_RS_DATA is for tests.
fn data_folder() -> PathBuf {
    if let Some(folder) = std::env::var_os("NOTEPAD_RS_DATA") {
        return folder.into();
    }
    let local = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    let folder = local.join("notepad.rs");
    // Run as administrator, the program has a window of its own. In the one that is already open,
    // it could not save what the user has no rights to change.
    if system::is_elevated() {
        folder.join("administrator")
    } else {
        folder
    }
}

/// Two programs would write over the same session. True when this is the only one. When there is
/// another, its window gets the files.
fn is_only_one(class: &HSTRING, files: &[PathBuf]) -> Result<bool> {
    unsafe {
        // Whoever has the mutex has the session, until the program ends, in whatever way it does.
        let mutex = CreateMutexW(None, false, class);
        // In milliseconds. The other one may be starting or closing.
        for wait in std::iter::once(0).chain([50; 200]) {
            match mutex {
                Ok(mutex) if [WAIT_OBJECT_0, WAIT_ABANDONED].contains(&WaitForSingleObject(mutex, wait)) => {
                    return Ok(true);
                }
                Ok(_) => {}
                // There is one, which this program has no rights to open.
                Err(_) => Sleep(wait),
            }
            if let Ok(window) = FindWindowW(class, None) {
                match give(window, files) {
                    Some(true) => return Ok(false),
                    None if IsWindow(Some(window)).as_bool() => break,
                    // It is closing.
                    _ => {}
                }
            }
        }
    }
    Err(Error::new(E_FAIL, "The window that is already open does not answer."))
}

/// Whether the window took the files, or None when it does not answer. For a window that ends before
/// it sees the message, Windows gives 0 as if that was the answer.
fn give(window: HWND, files: &[PathBuf]) -> Option<bool> {
    let mut paths: Vec<u16> = Vec::new();
    for file in files {
        paths.extend(file.as_os_str().encode_wide().chain([0]));
    }
    let data = COPYDATASTRUCT {
        dwData: 1,
        cbData: (paths.len() * 2) as u32,
        lpData: paths.as_mut_ptr().cast(),
    };
    unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        let _ = AllowSetForegroundWindow(process);
        let (w, l) = (WPARAM(0), LPARAM(&raw const data as isize));
        let mut taken = 0;
        let sent = SendMessageTimeoutW(window, WM_COPYDATA, w, l, SMTO_ABORTIFHUNG, 10_000, Some(&mut taken));
        (sent.0 != 0).then_some(taken != 0)
    }
}

pub fn run() {
    if let Err(error) = start() {
        system::message(
            HWND::default(),
            &format!("Notepad.rs could not start.\n\n{}", error.message()),
            MB_OK,
        );
    }
}

fn start() -> Result<()> {
    // Names of files may not be valid text, which `args` does not accept.
    let first = std::env::args_os().nth(1);
    match first.as_deref().and_then(OsStr::to_str) {
        Some("--register") => return register::add(),
        Some("--unregister") => return register::remove(),
        Some("--default") => return register::add().and_then(|()| register::ask_windows(HWND::default())),
        // These two need an administrator.
        Some("--replace") => return instead::replace(),
        Some("--restore") => return instead::restore(),
        _ => {}
    }
    let is_first = |name: &str| first.as_deref() == Some(OsStr::new(name));
    let (instead, remove) = (is_first("--notepad"), is_first("--remove-notepad"));
    let files: Vec<PathBuf> = if instead {
        instead::file().into_iter().collect()
    } else {
        let files = std::env::args_os().skip(if remove { 2 } else { 1 });
        files
            .map(|file| std::path::absolute(&file).unwrap_or(file.into()))
            .collect()
    };
    let waiting = files.first().filter(|_| instead).map(|file| Waiting::new(file));
    let folder = data_folder();
    // Each data folder has its own window.
    let mut hash = DefaultHasher::new();
    folder.hash(&mut hash);
    let class = HSTRING::from(format!("notepad.rs-{:x}", hash.finish()));
    if !is_only_one(&class, &files)? {
        let window = unsafe { FindWindowW(&class, None) }.unwrap_or_default();
        if remove {
            let _ = unsafe { PostMessageW(Some(window), app::REMOVE, WPARAM(0), LPARAM(0)) };
        }
        if let Some(Ok(waiting)) = waiting {
            waiting.until_closed(window);
        }
        return Ok(());
    }
    drop(waiting);

    let session = Store::new(folder.clone()).load();
    unsafe {
        let module = GetModuleHandleW(None)?;
        let icon = LoadIconW(Some(module.into()), PCWSTR(1 as _)).unwrap_or_default();
        let kind = WNDCLASSW {
            lpfnWndProc: Some(receive),
            hInstance: module.into(),
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&kind) == 0 {
            return Err(Error::from_thread());
        }
        let window = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            &class,
            w!("Notepad.rs"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(module.into()),
            None,
        )?;
        let show = place(window, &session);
        let app = App::new(window, folder, session, &files)?;
        APP.with(|state| *state.borrow_mut() = Some(app));
        DragAcceptFiles(window, true);
        fit(window);
        let _ = ShowWindow(window, show);
        let _ = UpdateWindow(window);
        if remove {
            let _ = PostMessageW(Some(window), app::REMOVE, WPARAM(0), LPARAM(0));
        } else {
            look_for_notes(window);
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        // DirectWrite has to go while its library is still loaded.
        panel::release();
        fonts::release();
        drop(APP.with(|state| state.borrow_mut().take()));
        paint::release();
    }
    Ok(())
}

/// Once, the program offers to bring the notes that are open in the Windows Notepad. Looking for
/// them is the work of another thread.
fn look_for_notes(window: HWND) {
    if with(|app| app.offered) != Some(false) || system::is_elevated() {
        return;
    }
    let Some(folder) = instead::notes_folder() else {
        return;
    };
    let (answer, notes) = channel();
    NOTES.set(Some(notes));
    let window = window.0 as usize;
    std::thread::spawn(move || {
        let _ = answer.send(notepad::notes(&folder));
        let _ = unsafe { PostMessageW(Some(HWND(window as _)), app::NOTES, WPARAM(0), LPARAM(0)) };
    });
}

fn offer_notes(window: HWND) {
    let Some(notes) = NOTES.take().and_then(|notes| notes.try_recv().ok()) else {
        return;
    };
    let question = match notes.len() {
        0 => None,
        1 => Some("There is 1 note open in the Windows Notepad.".to_owned()),
        count => Some(format!("There are {count} notes open in the Windows Notepad.")),
    };
    let wanted = question.is_some_and(|question| {
        let more = "Do you want to open them here too? Nothing changes in the Windows Notepad.";
        let more = if notes.len() == 1 {
            more.replace("them", "it")
        } else {
            more.into()
        };
        system::ask(window, &format!("{question}\n\n{more}"))
    });
    with(|app| app.import(if wanted { notes } else { Vec::new() }));
}

/// Puts the window where it was, if there is still a monitor there.
fn place(window: HWND, session: &Session) -> SHOW_WINDOW_CMD {
    unsafe {
        let last = session.window.map(|[left, top, right, bottom]| RECT {
            left,
            top,
            right,
            bottom,
        });
        let seen = last.filter(|r| r.right > r.left && !MonitorFromRect(r, MONITOR_DEFAULTTONULL).is_invalid());
        if let Some(last) = seen {
            let place = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                showCmd: SW_HIDE.0 as u32,
                rcNormalPosition: last,
                ..Default::default()
            };
            let _ = SetWindowPlacement(window, &place);
        } else {
            let size = |size: u32| (size * GetDpiForWindow(window) / 96) as i32;
            let _ = SetWindowPos(
                window,
                None,
                0,
                0,
                size(900),
                size(620),
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        if session.maximized {
            SW_SHOWMAXIMIZED
        } else {
            SW_SHOWNORMAL
        }
    }
}

fn fit(window: HWND) {
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(window, &mut area) };
    with(|app| app.resize(area.right, area.bottom));
}

fn down(key: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(key.0.into()) < 0 }
}

fn low(value: isize) -> i32 {
    i32::from(value as i16)
}

fn high(value: isize) -> i32 {
    i32::from((value >> 16) as i16)
}

/// The command of a shortcut.
fn shortcut(key: VIRTUAL_KEY, shift: bool) -> Option<Command> {
    Some(match (key, shift) {
        (VK_N | VK_T, false) => Command::New,
        (VK_O, false) => Command::Open,
        (VK_S, false) => Command::Save,
        (VK_S, true) => Command::SaveAs,
        (VK_W | VK_F4, false) => Command::CloseTab,
        (VK_T, true) => Command::Reopen,
        (VK_TAB, false) => Command::NextTab,
        (VK_TAB, true) => Command::PreviousTab,
        (VK_PRIOR, true) => Command::MoveTabLeft,
        (VK_NEXT, true) => Command::MoveTabRight,
        (VK_Z, false) => Command::Undo,
        (VK_Y, false) | (VK_Z, true) => Command::Redo,
        (VK_X, false) => Command::Cut,
        (VK_C | VK_INSERT, false) => Command::Copy,
        (VK_V, false) => Command::Paste,
        (VK_A, false) => Command::SelectAll,
        (VK_F, false) => Command::Find,
        (VK_H, false) => Command::Replace,
        // The plus sign needs Shift in some keyboards.
        (VK_OEM_PLUS, _) | (VK_ADD, false) => Command::ZoomIn,
        (VK_OEM_MINUS, _) | (VK_SUBTRACT, false) => Command::ZoomOut,
        (VK_0 | VK_NUMPAD0, false) => Command::ZoomReset,
        _ => return None,
    })
}

fn command(window: HWND, command: Command) {
    match command {
        Command::Open => files::open(window),
        Command::Save => files::save(window, false),
        Command::SaveAs => files::save(window, true),
        Command::CloseTab => {
            if let Some(tab) = with(|app| app.active) {
                files::close(window, tab);
            }
        }
        Command::Exit => unsafe {
            let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
        },
        // Other programs take part in these, and the window may get messages meanwhile.
        Command::Cut | Command::Copy => {
            let text = with(|app| app.selected()).flatten();
            if text.is_some_and(|text| system::copy(window, &text)) && command == Command::Cut {
                with(|app| app.command(Command::Delete));
            }
        }
        Command::Paste => {
            let Some(mut paste) = with(|app| app.doc().paste()) else {
                return;
            };
            if system::paste(window, |part| paste.push(part)) {
                with(|app| app.insert(paste.finish(), Kind::Other));
            } else {
                system::message(window, "There is not enough free memory for this text.", MB_OK);
            }
        }
        Command::Find => panel::open(window, false),
        Command::Replace => panel::open(window, true),
        Command::Font => fonts::open(window),
        Command::Update => update::look(window),
        Command::FindNext | Command::FindPrevious => {
            let step = if command == Command::FindNext {
                Step::Next
            } else {
                Step::Previous
            };
            if with(|app| app.find_match(step)) == Some(false) {
                panel::open(window, false);
            }
        }
        Command::SetDefault => {
            if let Err(error) = register::add().and_then(|()| register::ask_windows(window)) {
                let text = format!("Notepad.rs could not be registered.\n\n{error}");
                system::message(window, &text, MB_OK);
            }
        }
        _ => {
            with(|app| app.command(command));
        }
    }
}

/// True when the key was used.
fn key(window: HWND, key: VIRTUAL_KEY) -> bool {
    let (ctrl, shift, alt) = (down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU));
    // Ctrl and Alt together are AltGr, which types characters.
    if ctrl
        && !alt
        && let Some(chosen) = shortcut(key, shift)
    {
        command(window, chosen);
        return true;
    }
    match (key, shift, ctrl) {
        (VK_INSERT, true, false) => command(window, Command::Paste),
        (VK_DELETE, true, false) => command(window, Command::Cut),
        (VK_F3, false, _) => command(window, Command::FindNext),
        (VK_F3, true, _) => command(window, Command::FindPrevious),
        (VK_ESCAPE, ..) => {
            if with(|app| app.put_back()) != Some(true) {
                panel::close(window);
            }
        }
        _ => return with(|app| app.key(key, ctrl && !alt, shift)).unwrap_or(false),
    }
    true
}

/// Another tab may be under the mouse after it. When there was a question, the mouse went to it.
fn close_with_mouse(window: HWND, tab: usize, l: LPARAM) {
    if files::close(window, tab) {
        with(|app| {
            let part = app.part_at(low(l.0), high(l.0));
            app.hover(part);
        });
    }
}

/// The part of the window under a point of the screen.
fn part_at(window: HWND, l: LPARAM) -> Part {
    let mut at = POINT {
        x: low(l.0),
        y: high(l.0),
    };
    unsafe {
        let _ = ScreenToClient(window, &mut at);
    }
    with(|app| app.part_at(at.x, at.y)).unwrap_or(Part::None)
}

fn rescale(dpi: u32) {
    with(|app| app.rescale(dpi));
    place_panels();
}

fn place_panels() {
    panel::place();
    fonts::place();
}

fn watch_mouse(window: HWND, flags: TRACKMOUSEEVENT_FLAGS) {
    let mut track = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE | flags,
        hwndTrack: window,
        dwHoverTime: 0,
    };
    unsafe {
        let _ = TrackMouseEvent(&mut track);
    }
}

extern "system" fn receive(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match handle(window, message, w, l) {
        Some(result) => LRESULT(result),
        None => unsafe { DefWindowProcW(window, message, w, l) },
    }
}

/// None leaves the message to Windows.
fn handle(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> Option<isize> {
    unsafe {
        match message {
            // The bar with the tabs takes the place of the title. The other borders stay.
            WM_NCCALCSIZE if w.0 != 0 => {
                let area = &mut *(l.0 as *mut RECT);
                let top = area.top;
                DefWindowProcW(window, message, w, l);
                area.top = top;
                if IsZoomed(window).as_bool() {
                    // A maximized window is larger than the monitor by its borders.
                    let dpi = GetDpiForWindow(window);
                    let border = |size| GetSystemMetricsForDpi(size, dpi);
                    area.top += border(SM_CYSIZEFRAME) + border(SM_CXPADDEDBORDER);
                }
                Some(0)
            }
            WM_NCHITTEST => {
                let borders = DefWindowProcW(window, message, w, l).0;
                if borders != HTCLIENT as isize && borders != HTCAPTION as isize {
                    return Some(borders);
                }
                let mut at = POINT {
                    x: low(l.0),
                    y: high(l.0),
                };
                let _ = ScreenToClient(window, &mut at);
                let part = part_at(window, l);
                let buttons = matches!(part, Part::Minimize | Part::Maximize | Part::Close);
                let edge = if buttons { 3 } else { 6 };
                if at.y < edge * GetDpiForWindow(window) as i32 / 96 && !IsZoomed(window).as_bool() {
                    return Some(HTTOP as isize);
                }
                // Windows shows its window layouts over HTMAXBUTTON.
                let place = match part {
                    Part::Minimize => HTMINBUTTON,
                    Part::Maximize => HTMAXBUTTON,
                    Part::Close => HTCLOSE,
                    Part::Caption => HTCAPTION,
                    _ => HTCLIENT,
                };
                Some(place as isize)
            }
            WM_NCMOUSEMOVE => {
                let part = part_at(window, l);
                with(|app| app.hover(part));
                watch_mouse(window, TME_NONCLIENT);
                None
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if [HTMINBUTTON, HTMAXBUTTON, HTCLOSE].contains(&(w.0 as u32)) => {
                let part = part_at(window, l);
                with(|app| app.press(part));
                Some(0)
            }
            WM_NCLBUTTONUP if [HTMINBUTTON, HTMAXBUTTON, HTCLOSE].contains(&(w.0 as u32)) => {
                let part = part_at(window, l);
                if with(|app| app.release(part)) == Some(true) {
                    let order = match part {
                        Part::Minimize => SC_MINIMIZE,
                        Part::Maximize if IsZoomed(window).as_bool() => SC_RESTORE,
                        Part::Maximize => SC_MAXIMIZE,
                        _ => SC_CLOSE,
                    };
                    let _ = PostMessageW(Some(window), WM_SYSCOMMAND, WPARAM(order as usize), LPARAM(0));
                }
                Some(0)
            }
            WM_MOUSELEAVE | WM_NCMOUSELEAVE => {
                with(|app| app.hover(Part::None));
                Some(0)
            }
            WM_MOUSEMOVE => {
                with(|app| {
                    if app.is_dragging() {
                        app.mouse_drag(low(l.0), high(l.0));
                    } else {
                        let part = app.part_at(low(l.0), high(l.0));
                        app.hover(part);
                    }
                });
                watch_mouse(window, TRACKMOUSEEVENT_FLAGS(0));
                Some(0)
            }
            WM_LBUTTONDOWN => {
                let shift = w.0 as u32 & MK_SHIFT_BIT != 0;
                if GetFocus() != window {
                    let _ = SetFocus(Some(window));
                }
                SetCapture(window);
                with(|app| app.mouse_down(low(l.0), high(l.0), shift, GetMessageTime()));
                Some(0)
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                match with(|app| app.mouse_up(low(l.0), high(l.0))) {
                    Some(Part::Menu) => {
                        if let Some((rows, y)) = with(|app| (app.main_menu(), app.bar_height())) {
                            system::menu(window, 0, y, &rows);
                        }
                    }
                    Some(Part::CloseTab(tab)) => close_with_mouse(window, tab, l),
                    _ => {}
                }
                Some(0)
            }
            WM_CAPTURECHANGED if l.0 != window.0 as isize => {
                with(|app| app.end_drag());
                Some(0)
            }
            WM_MBUTTONUP => {
                let part = with(|app| app.part_at(low(l.0), high(l.0)));
                if let Some(Part::Tab(tab) | Part::CloseTab(tab)) = part {
                    close_with_mouse(window, tab, l);
                }
                Some(0)
            }
            WM_RBUTTONUP => {
                let (x, y) = (low(l.0), high(l.0));
                let rows = with(|app| {
                    (app.part_at(x, y) == Part::Text).then(|| {
                        app.context_click(x, y);
                        app.text_menu()
                    })
                });
                if let Some(Some(rows)) = rows {
                    system::menu(window, x, y, &rows);
                }
                Some(0)
            }
            // The menu key and Shift+F10.
            WM_CONTEXTMENU if l.0 == -1 => {
                let menu = with(|app| (app.text_menu(), app.caret_point().unwrap_or_default()));
                if let Some((rows, at)) = menu {
                    system::menu(window, at.x, at.y, &rows);
                }
                Some(0)
            }
            WM_MOUSEWHEEL => {
                let (delta, keys) = (high(w.0 as isize), w.0 as u32);
                use Part::*;
                let over_tabs = matches!(part_at(window, l), Tab(_) | CloseTab(_) | Earlier | Later | Add);
                with(|app| match (keys & MK_CONTROL_BIT != 0, keys & MK_SHIFT_BIT != 0) {
                    (true, _) => app.wheel_zoom(delta),
                    _ if over_tabs && app.wheel_tabs(delta) => {}
                    (_, true) => app.wheel_across(-delta),
                    _ => app.wheel(delta),
                });
                if over_tabs && with(|app| app.is_dragging()) == Some(false) {
                    // Another tab may be under the mouse now.
                    let part = part_at(window, l);
                    with(|app| app.hover(part));
                }
                Some(0)
            }
            WM_MOUSEHWHEEL => {
                with(|app| app.wheel_across(high(w.0 as isize)));
                Some(0)
            }
            WM_SETCURSOR if low(l.0) == HTCLIENT as i32 && w.0 == window.0 as usize => {
                let mut at = POINT::default();
                let _ = GetCursorPos(&mut at);
                let _ = ScreenToClient(window, &mut at);
                let text = with(|app| app.part_at(at.x, at.y)) == Some(Part::Text);
                SetCursor(LoadCursorW(None, if text { IDC_IBEAM } else { IDC_ARROW }).ok());
                Some(1)
            }
            WM_KEYDOWN => key(window, VIRTUAL_KEY(w.0 as u16)).then_some(0),
            WM_CHAR => {
                with(|app| app.char(w.0 as u16));
                Some(0)
            }
            WM_SYSKEYDOWN if w.0 == VK_Z.0 as usize => {
                command(window, Command::WordWrap);
                Some(0)
            }
            // Windows would beep, as no menu has this letter.
            WM_SYSCHAR if w.0 | 0x20 == 'z' as usize => Some(0),
            // Alt alone would wait for a key of a menu that is not there.
            WM_SYSCOMMAND if w.0 & 0xFFF0 == SC_KEYMENU as usize && l.0 == 0 => Some(0),
            WM_COMMAND => {
                if let Some(chosen) = Command::from_id(w.0 as u16) {
                    command(window, chosen);
                }
                Some(0)
            }
            WM_IME_STARTCOMPOSITION => {
                let at = with(|app| app.caret_point()).flatten();
                let context = ImmGetContext(window);
                if let Some(at) = at {
                    let form = COMPOSITIONFORM {
                        dwStyle: CFS_POINT,
                        ptCurrentPos: at,
                        ..Default::default()
                    };
                    let _ = ImmSetCompositionWindow(context, &form);
                }
                let _ = ImmReleaseContext(window, context);
                None
            }
            // Back from another program, the keyboard goes to where it was, also in the panel.
            WM_ACTIVATE => {
                if w.0 as u32 & 0xFFFF == WA_INACTIVE {
                    FOCUS.set(GetFocus());
                    return None;
                }
                let last = FOCUS.take();
                if !IsChild(window, last).as_bool() || !panel::is_open() {
                    return None;
                }
                let _ = SetFocus(Some(last));
                Some(0)
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                with(|app| app.set_focus(message == WM_SETFOCUS));
                Some(0)
            }
            WM_TIMER => {
                with(|app| match w.0 {
                    app::BLINK => app.blink(),
                    app::KEEP => app.keep(),
                    app::COUNT => app.count_matches(),
                    app::SLIDE => app.slide_on(),
                    app::REPEAT => app.repeat(120),
                    _ => {
                        // Not while Windows asks for a password, on a screen of its own.
                        let mut at = POINT::default();
                        if GetCursorPos(&mut at).is_ok() && ScreenToClient(window, &mut at).as_bool() {
                            app.mouse_drag(at.x, at.y);
                        }
                    }
                });
                Some(0)
            }
            WM_ERASEBKGND => Some(1),
            WM_PAINT => with(|app| app.paint()).map(|_| 0),
            WM_PRINTCLIENT => {
                with(|app| app.print(HDC(w.0 as _)));
                Some(0)
            }
            WM_SIZE => {
                if w.0 as u32 == SIZE_MINIMIZED {
                    with(|app| app.minimized());
                } else {
                    with(|app| app.resize(low(l.0), high(l.0)));
                    place_panels();
                }
                Some(0)
            }
            WM_GETMINMAXINFO => {
                let size = |size: u32| (size * GetDpiForWindow(window) / 96) as i32;
                (*(l.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                    x: size(400),
                    y: size(200),
                };
                Some(0)
            }
            WM_DPICHANGED => {
                rescale(w.0 as u32 & 0xFFFF);
                let r = *(l.0 as *const RECT);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = SetWindowPos(window, None, r.left, r.top, r.right - r.left, r.bottom - r.top, flags);
                Some(0)
            }
            // For tests: Windows does not let another program send the message above.
            #[cfg(debug_assertions)]
            app::RESCALE => {
                rescale(w.0 as u32);
                Some(0)
            }
            WM_FONTCHANGE => {
                fonts::changed();
                None
            }
            // The theme, or how letters are drawn.
            WM_SETTINGCHANGE => {
                with(|app| app.look_changed());
                place_panels();
                None
            }
            WM_DROPFILES => {
                let drop = HDROP(w.0 as _);
                let names = (0..DragQueryFileW(drop, u32::MAX, None)).map(|n| {
                    let mut name = vec![0; DragQueryFileW(drop, n, None) as usize + 1];
                    let length = DragQueryFileW(drop, n, Some(&mut name)) as usize;
                    PathBuf::from(OsString::from_wide(&name[..length]))
                });
                let paths: Vec<PathBuf> = names.collect();
                DragFinish(drop);
                with(|app| app.open(&paths));
                Some(0)
            }
            // Between the decision to close and the end of the window, whoever starts has to wait.
            WM_COPYDATA if CLOSING.get() => Some(0),
            WM_COPYDATA if l.0 != 0 => {
                let data = &*(l.0 as *const COPYDATASTRUCT);
                if data.dwData == 1 && data.cbData > 1 && !data.lpData.is_null() {
                    let text = std::slice::from_raw_parts(data.lpData.cast::<u16>(), data.cbData as usize / 2);
                    let paths = text.split(|unit| *unit == 0).filter(|path| !path.is_empty());
                    let paths = paths.map(|path| PathBuf::from(OsString::from_wide(path)));
                    // The other program waits for the answer, and the state may be in use. The
                    // files are opened just after.
                    GIVEN.with_borrow_mut(|given| given.extend(paths));
                    let _ = PostMessageW(Some(window), app::GIVEN, WPARAM(0), LPARAM(0));
                }
                if IsIconic(window).as_bool() {
                    let _ = ShowWindow(window, SW_RESTORE);
                }
                let _ = SetForegroundWindow(window);
                Some(1)
            }
            app::ANSWER => {
                with(|app| app.take_answers());
                Some(0)
            }
            app::GIVEN => {
                with(|app| app.open(&GIVEN.take()));
                Some(0)
            }
            app::NOTES => {
                offer_notes(window);
                Some(0)
            }
            app::REMOVE => {
                instead::remove_notepad(window);
                Some(0)
            }
            app::UPDATE => {
                update::tell(window, w.0);
                Some(0)
            }
            app::REMOVED => {
                if w.0 != 0 {
                    let text = "The Windows Notepad could not be removed. Its notes are also here now.";
                    system::message(window, text, MB_OK);
                }
                Some(0)
            }
            app::SAVED => {
                with(|app| app.take_saved());
                Some(0)
            }
            app::NOTICE => {
                let mut notices = with(|app| std::mem::take(&mut app.notices)).unwrap_or_default();
                let more = notices.len().saturating_sub(5);
                notices.truncate(5);
                if more > 0 {
                    notices.push(format!("And {more} more."));
                }
                if !notices.is_empty() {
                    system::message(window, &notices.join("\n\n"), MB_OK);
                }
                Some(0)
            }
            // Another start gave files just before: they are opened, instead of being lost.
            WM_CLOSE if GIVEN.with_borrow(|given| !given.is_empty()) => Some(0),
            WM_CLOSE => {
                // Closing the window never asks about unsaved text, unless it could not be kept.
                if let Some(Err(error)) = with(|app| app.keep_now()) {
                    let question = format!(
                        "The unsaved text could not be kept for the next time.\n\n{error}\n\nClose and lose it?"
                    );
                    if !system::message(window, &question, MB_YESNO | MB_DEFBUTTON2) {
                        return Some(0);
                    }
                }
                CLOSING.set(true);
                let _ = DestroyWindow(window);
                Some(0)
            }
            WM_ENDSESSION if w.0 != 0 => {
                with(|app| app.keep_now());
                Some(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                Some(0)
            }
            _ => None,
        }
    }
}

const MK_SHIFT_BIT: u32 = 4;
const MK_CONTROL_BIT: u32 = 8;
