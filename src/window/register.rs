//! Tells Windows that this program opens text files, for the user alone and without administrator
//! rights. Windows only lets the user choose the default program, in its settings.

use windows::{
    Win32::{
        Foundation::*,
        System::Registry::*,
        UI::{Shell::*, WindowsAndMessaging::SW_SHOWNORMAL},
    },
    core::*,
};

const TYPES: [&str; 8] = [".txt", ".text", ".log", ".md", ".ini", ".inf", ".cfg", ".conf"];
/// The name of the kind of file, which every type above points to.
const KIND: &str = "notepad.rs.text";

struct Value {
    key: String,
    name: &'static str,
    text: String,
}

fn values(program: &str) -> Vec<Value> {
    let value = |key: String, name, text: &str| Value {
        key,
        name,
        text: text.to_owned(),
    };
    let kind = format!("Classes\\{KIND}");
    let about = "notepad.rs\\Capabilities";
    let mut values = vec![
        value(kind.clone(), "", "Text file"),
        value(format!("{kind}\\DefaultIcon"), "", &format!("\"{program}\",0")),
        value(
            format!("{kind}\\shell\\open\\command"),
            "",
            &format!("\"{program}\" \"%1\""),
        ),
        value(about.to_owned(), "ApplicationName", "notepad.rs"),
        value(about.to_owned(), "ApplicationDescription", "Plain text editor"),
        value(about.to_owned(), "ApplicationIcon", &format!("\"{program}\",0")),
        value(
            "RegisteredApplications".to_owned(),
            "notepad.rs",
            "Software\\notepad.rs\\Capabilities",
        ),
    ];
    for kind in TYPES {
        values.push(Value {
            key: format!("{about}\\FileAssociations"),
            name: kind,
            text: KIND.to_owned(),
        });
        // In the list of "Open with".
        values.push(value(format!("Classes\\{kind}\\OpenWithProgids"), KIND, ""));
    }
    values
}

fn write(base: &str, program: &str) -> Result<()> {
    for value in values(program) {
        let text = HSTRING::from(&value.text);
        let bytes = (text.len() + 1) * 2;
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                &HSTRING::from(format!("{base}\\{}", value.key)),
                &HSTRING::from(value.name),
                REG_SZ.0,
                Some(text.as_ptr().cast()),
                bytes as u32,
            )
            .ok()?;
        }
    }
    Ok(())
}

/// Takes out only what `write` puts in. Keys of file types also belong to other programs.
fn erase(base: &str) -> Result<()> {
    let missing = |result: WIN32_ERROR| match result {
        ERROR_FILE_NOT_FOUND => Ok(()),
        other => other.ok(),
    };
    for tree in [format!("Classes\\{KIND}"), "notepad.rs".to_owned()] {
        let tree = HSTRING::from(format!("{base}\\{tree}"));
        missing(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &tree) })?;
    }
    let shared = |key: &str| key == "RegisteredApplications" || key.ends_with("OpenWithProgids");
    for value in values("").iter().filter(|value| shared(&value.key)) {
        let key = HSTRING::from(format!("{base}\\{}", value.key));
        missing(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &key, &HSTRING::from(value.name)) })?;
    }
    Ok(())
}

/// Windows reads the icons and the names of the types again.
fn tell_windows() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

pub fn add() -> Result<()> {
    let program = std::env::current_exe().map_err(|error| Error::new(E_FAIL, error.to_string()))?;
    write("Software", &program.to_string_lossy())?;
    tell_windows();
    Ok(())
}

pub fn remove() -> Result<()> {
    erase("Software")?;
    tell_windows();
    Ok(())
}

/// Opens the page of the settings where the types of this program are chosen.
pub fn ask_windows(window: HWND) -> Result<()> {
    let page = w!("ms-settings:defaultapps?registeredAppUser=notepad.rs");
    let answer = unsafe { ShellExecuteW(Some(window), None, page, None, None, SW_SHOWNORMAL) };
    // Numbers up to 32 are errors.
    if answer.0 as usize > 32 {
        Ok(())
    } else {
        Err(Error::from_thread())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(base: &str, key: &str, name: &str) -> Option<String> {
        let mut text = [0u16; 300];
        let mut size = size_of_val(&text) as u32;
        let key = HSTRING::from(format!("{base}\\{key}"));
        let place = Some(text.as_mut_ptr().cast());
        let name = HSTRING::from(name);
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                &name,
                RRF_RT_REG_SZ,
                None,
                place,
                Some(&mut size),
            )
        };
        read.is_ok()
            .then(|| String::from_utf16_lossy(&text[..size as usize / 2 - 1]))
    }

    /// In a key of its own, away from the real one.
    #[test]
    fn what_is_written_is_taken_out() {
        let base = format!("Software\\notepad.rs-test-{}", std::process::id());
        let shared = "Classes\\.txt\\OpenWithProgids";
        write(&base, "C:\\my programs\\n.exe").unwrap();
        let other = HSTRING::from(format!("{base}\\{shared}"));
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &other, w!("other"), REG_SZ.0, None, 0) }
            .ok()
            .unwrap();
        let command = read(&base, "Classes\\notepad.rs.text\\shell\\open\\command", "");
        assert_eq!(command.as_deref(), Some("\"C:\\my programs\\n.exe\" \"%1\""));
        let types = "notepad.rs\\Capabilities\\FileAssociations";
        assert_eq!(read(&base, types, ".txt").as_deref(), Some("notepad.rs.text"));
        assert!(read(&base, shared, KIND).is_some());

        erase(&base).unwrap();
        erase(&base).unwrap();
        assert!(read(&base, types, ".txt").is_none());
        assert!(read(&base, shared, KIND).is_none());
        assert!(read(&base, "RegisteredApplications", "notepad.rs").is_none());
        assert!(read(&base, shared, "other").is_some());
        let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&base)) };
    }
}
