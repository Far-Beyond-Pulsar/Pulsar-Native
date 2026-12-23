//! Small programs a platform's build needs on this machine, compiled from a
//! single source file when the build runs, and what they have to know of the
//! machine's own Cargo setup.

use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_fs::virtual_fs;

use crate::tool;

const COMPILE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The program `name` made of `source` (`std` only), in the project's target
/// directory. Compiled with the toolchain that builds the project, and again
/// only when the source changes: one program per name, overwritten.
pub fn host_program(project_root: &Path, name: &str, source: &str) -> Result<PathBuf, String> {
    let folder = crate::entry::target_directory(project_root)?.join("pulsar/tools");
    let program = folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let code = folder.join(format!("{name}.rs"));
    let built = folder.join(format!("{name}.built"));
    if virtual_fs::is_file(&program)
        && virtual_fs::read_to_string(&built).is_ok_and(|built| built == source)
    {
        return Ok(program);
    }
    virtual_fs::create_dir_all(&folder).map_err(|error| failed(&folder, error))?;
    virtual_fs::write_file(&code, source.as_bytes()).map_err(|error| failed(&code, error))?;
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let crate_name = name.replace('-', "_");
    let (out, input) = (program.to_string_lossy(), code.to_string_lossy());
    let args = [
        "--edition=2021",
        "-O",
        "--crate-name",
        &crate_name,
        "-o",
        &out,
        &input,
    ];
    let said = smol::block_on(tool::run_in(project_root, rustc, &args, COMPILE_TIMEOUT))
        .map_err(|error| format!("could not compile {name}: {error:?}"))?;
    if !said.success {
        return Err(format!("could not compile {name}: {}", said.stderr.trim()));
    }
    virtual_fs::write_file(&built, source.as_bytes()).map_err(|error| failed(&built, error))?;
    Ok(program)
}

fn failed(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

/// The `rustc` wrapper this machine builds the project at `project_root` with,
/// as Cargo would find it: the environment, then the configuration files. A
/// build that sets its own wrapper runs this one behind it.
pub fn configured_rustc_wrapper(project_root: &Path) -> Option<String> {
    let set = |name: &str| std::env::var(name).ok();
    let home = set("CARGO_HOME").map(PathBuf::from).or_else(|| {
        set("USERPROFILE")
            .or_else(|| set("HOME"))
            .map(|home| Path::new(&home).join(".cargo"))
    });
    let folders = project_root
        .ancestors()
        .map(|folder| folder.join(".cargo"))
        .chain(home);
    wrapper_from(
        set("RUSTC_WRAPPER").or_else(|| set("CARGO_BUILD_RUSTC_WRAPPER")),
        folders,
        |path| virtual_fs::read_to_string(path).ok(),
    )
}

/// `variable` when the environment sets it (empty turns wrapping off), else the
/// nearest configuration folder's `build.rustc-wrapper`.
fn wrapper_from(
    variable: Option<String>,
    folders: impl Iterator<Item = PathBuf>,
    read: impl Fn(&Path) -> Option<String>,
) -> Option<String> {
    if let Some(wrapper) = variable {
        return Some(wrapper).filter(|wrapper| !wrapper.is_empty());
    }
    for folder in folders {
        let Some(text) = read(&folder.join("config.toml")).or_else(|| read(&folder.join("config")))
        else {
            continue;
        };
        let Ok(config) = text.parse::<toml::Table>() else {
            continue;
        };
        let Some(wrapper) = config
            .get("build")
            .and_then(|build| build.get("rustc-wrapper"))
            .and_then(|wrapper| wrapper.as_str())
        else {
            continue;
        };
        // A path is relative to the folder that holds `.cargo`; a bare name
        // is looked up on `PATH`.
        let path = match folder.parent() {
            Some(parent) if wrapper.contains(['/', '\\']) => {
                parent.join(wrapper).to_string_lossy().into_owned()
            }
            _ => wrapper.to_owned(),
        };
        return Some(path).filter(|path| !path.is_empty());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_wins_over_the_nearest_configuration() {
        let folders = || [PathBuf::from("p/.cargo"), PathBuf::from("home")].into_iter();
        let read = |path: &Path| {
            (path == Path::new("home").join("config.toml"))
                .then(|| "[build]\nrustc-wrapper = \"sccache\"\n".to_owned())
        };
        assert_eq!(
            wrapper_from(None, folders(), read).as_deref(),
            Some("sccache")
        );
        assert_eq!(
            wrapper_from(Some("mine".into()), folders(), read).as_deref(),
            Some("mine")
        );
        assert_eq!(wrapper_from(Some(String::new()), folders(), read), None);
        assert_eq!(wrapper_from(None, folders(), |_| None), None);
    }
}
