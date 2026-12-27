//! Microsoft's compiler works only with variables that its command prompt
//! sets. Visual Studio's own generator does without them, but Ninja does not.

#[cfg(any(windows, test))]
use std::collections::HashMap;

/// The variables for building for a target, such as `x64`. Empty if there is
/// no Visual Studio, or if they are set already.
#[cfg(not(windows))]
pub fn environment(_target: &str) -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(windows)]
pub fn environment(target: &str) -> Vec<(String, String)> {
    use std::sync::{LazyLock, Mutex, PoisonError};
    type Known = Mutex<HashMap<String, Vec<(String, String)>>>;
    static KNOWN: LazyLock<Known> = LazyLock::new(Known::default);
    // Verso was started from such a command prompt.
    if std::env::var_os("VSCMD_VER").is_some() {
        return Vec::new();
    }
    // Others wait, instead of asking for the same.
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(variables) = known.get(target) {
        return variables.clone();
    }
    // Asked again next time if it fails, as it may be installed by then.
    let Some(variables) = ask(target) else {
        return Vec::new();
    };
    known.insert(target.to_owned(), variables.clone());
    variables
}

#[cfg(windows)]
fn ask(target: &str) -> Option<Vec<(String, String)>> {
    use std::path::PathBuf;
    use verso_core::background_command;
    let programs = PathBuf::from(std::env::var_os("ProgramFiles(x86)")?);
    let finder = programs.join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    let found = background_command(finder)
        .args(["-products", "*", "-sort", "-utf8"])
        .args(["-property", "installationPath"])
        .output()
        .ok()?;
    let found = String::from_utf8(found.stdout).ok()?;
    // The newest one that has the compiler.
    let folders = found.lines().map(|line| PathBuf::from(line.trim()));
    let mut folders = folders.map(|folder| folder.join(r"VC\Auxiliary\Build"));
    let folder = folders.find(|folder| folder.join("vcvarsall.bat").is_file())?;
    // With `/u` it writes UTF-16, and not the letters of some code page.
    let output = background_command("cmd")
        .args(["/d", "/u", "/c"])
        .arg(format!(r"call .\vcvarsall.bat {target} >nul 2>nul && set"))
        .current_dir(folder)
        .output()
        .ok()?;
    let variables = read(&output.stdout);
    (output.status.success() && !variables.is_empty()).then_some(variables)
}

/// Reads what `set` writes.
#[cfg(any(windows, test))]
fn read(output: &[u8]) -> Vec<(String, String)> {
    let letters = output.as_chunks::<2>().0.iter();
    let letters: Vec<_> = letters.map(|c| u16::from_le_bytes(*c)).collect();
    let text = String::from_utf16_lossy(&letters);
    let variables = text.lines().filter_map(|line| line.split_once('='));
    let variables = variables.filter(|(name, _)| !name.is_empty());
    let variables: HashMap<_, _> = variables.collect();
    let variables = variables.into_iter();
    variables.map(|(k, v)| (k.into(), v.into())).collect()
}

/// The target to set the compiler up for, if a build needs that at all.
pub fn target(
    generator: Option<&str>,
    compiler: Option<&str>,
    architecture: Option<&str>,
    arm: bool,
) -> Option<String> {
    // Without one, CMake takes Visual Studio itself.
    let generator = generator?;
    if ["Visual Studio", "MinGW", "MSYS"]
        .iter()
        .any(|own| generator.starts_with(own))
    {
        return None;
    }
    if let Some(compiler) = compiler {
        let name = compiler.rsplit(['/', '\\']).next()?.to_lowercase();
        let name = name.strip_suffix(".exe").unwrap_or(&name);
        // Clang uses Microsoft's libraries.
        if !["cl", "clang-cl", "clang", "clang++"].contains(&name) {
            return None;
        }
    }
    let architecture = architecture.unwrap_or_default().to_lowercase();
    let target = match (&architecture[..], arm) {
        ("win32" | "x86", false) => "x64_x86",
        ("win32" | "x86", true) => "arm64_x86",
        ("arm64", false) => "x64_arm64",
        ("x64", true) => "arm64_x64",
        (_, false) => "x64",
        (_, true) => "arm64",
    };
    Some(target.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_builds_that_need_it_are_set_up() {
        let target = |generator, compiler, architecture| {
            super::target(generator, compiler, architecture, false)
        };
        assert_eq!(target(Some("Ninja"), None, None).as_deref(), Some("x64"));
        let clang = target(
            Some("Ninja"),
            Some(r"C:\LLVM\bin\Clang-CL.exe"),
            Some("Win32"),
        );
        assert_eq!(clang.as_deref(), Some("x64_x86"));
        assert_eq!(
            target(Some("Ninja"), Some("C:/mingw/bin/g++.exe"), None),
            None
        );
        assert_eq!(
            target(Some("Visual Studio 17 2022"), None, Some("x64")),
            None
        );
        assert_eq!(target(None, None, None), None);
    }

    #[test]
    fn variables_are_read() {
        let text = "=C:=C:\\\r\nPATH=C:\\J\u{f6}rg;D:\\a=b\r\nEMPTY=\r\n";
        let bytes: Vec<_> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut read = read(&bytes);
        read.sort();
        let path = ("PATH".into(), "C:\\J\u{f6}rg;D:\\a=b".into());
        assert_eq!(read, [("EMPTY".into(), String::new()), path]);
    }
}
