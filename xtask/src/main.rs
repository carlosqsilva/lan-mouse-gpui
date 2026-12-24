//! Build and packaging tasks, run with `cargo xtask <command>`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use cargo_metadata::{Metadata, MetadataCommand};
use clap::{Parser, Subcommand};

/// Contains `AppIcon.icns`, which is drawn for each size, while cargo-bundle
/// scales the Linux icon that is listed in Cargo.toml.
const MACOS_RESOURCES: &str = "resources/macos";
const MENUBAR_IMAGES: [&str; 3] = [
    "MenuBarIconTemplate.png",
    "MenuBarIconTemplate@2x.png",
    "MenuBarIconTemplate@3x.png",
];
const APP_NAME: &str = "Lan Mouse.app";
const EXECUTABLE: &str = "lan-mouse";

#[derive(Parser)]
#[command(about = "Lan Mouse build and packaging tasks")]
struct Cli {
    #[command(subcommand)]
    command: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Build the macOS app bundle: run `cargo bundle`, add the icons and sign
    /// it.
    BundleMacos {
        /// Build in release mode.
        #[arg(long)]
        release: bool,
        /// Build with the given cargo profile, e.g. `release-fast`.
        #[arg(long, value_name = "NAME", conflicts_with = "release")]
        profile: Option<String>,
    },
}

fn main() -> Result<()> {
    let root = workspace_root();
    match Cli::parse().command {
        Task::BundleMacos { release, profile } => {
            // Fail before building anything.
            if !cfg!(target_os = "macos") {
                bail!("bundle-macos only runs on macOS");
            }
            let profile = match &profile {
                Some(profile) => profile,
                None if release => "release",
                None => "dev",
            };
            cargo_bundle(&root, profile)?;
            let exec_path = bundle_executable(&root, profile)?;
            let app = app_bundle(&exec_path)?;
            check_libraries(&exec_path)?;
            add_icons(&root.join(MACOS_RESOURCES), &app.join("Contents/Resources"))?;
            sign(app)
        }
    }
}

/// Fails if the executable needs libraries that are not part of macOS, e.g.
/// because a build script found them in Homebrew. The app would not start on
/// other machines.
fn check_libraries(exec_path: &Path) -> Result<()> {
    let output = Command::new("otool")
        .arg("-L")
        .arg(exec_path)
        .output()
        .context("running otool")?;
    if !output.status.success() {
        bail!("otool failed: {}", output.status);
    }
    let foreign = foreign_libraries(&String::from_utf8_lossy(&output.stdout));
    if !foreign.is_empty() {
        bail!("the app links to libraries that are not part of macOS: {foreign:?}");
    }
    Ok(())
}

/// `otool -L` prints the file name, followed by an indented line per library.
fn foreign_libraries(otool: &str) -> Vec<String> {
    otool
        .lines()
        .filter(|line| line.starts_with(char::is_whitespace))
        .filter_map(|line| line.split_whitespace().next())
        .filter(|lib| !lib.starts_with("/usr/lib/") && !lib.starts_with("/System/"))
        .map(Into::into)
        .collect()
}

fn app_bundle(exec_path: &Path) -> Result<&Path> {
    exec_path
        .ancestors()
        .find(|path| path.ends_with(APP_NAME))
        .context("the executable is not in an app bundle")
}

/// Adds the menu bar images and replaces the app icon. That keeps the name
/// chosen by cargo-bundle, which is also in the `Info.plist`.
fn add_icons(source: &Path, resources: &Path) -> Result<()> {
    let mut icons = Vec::new();
    for entry in
        fs::read_dir(resources).with_context(|| format!("reading {}", resources.display()))?
    {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "icns")
        {
            icons.push(path);
        }
    }
    let [icon] = &icons[..] else {
        bail!("expected one app icon in the bundle, found {icons:?}");
    };
    fs::copy(source.join("AppIcon.icns"), icon).context("copying the app icon")?;
    for name in MENUBAR_IMAGES {
        fs::copy(source.join(name), resources.join(name))
            .with_context(|| format!("copying {name}"))?;
    }
    Ok(())
}

/// Signs the bundle ad hoc: without a certificate, but with its identifier,
/// which macOS needs to remember permissions.
fn sign(app: &Path) -> Result<()> {
    run(Command::new("codesign")
        .args(["--force", "--sign", "-"])
        .arg(app))
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace root")
        .to_path_buf()
}

/// The target directory, which the environment or a Cargo config can change.
/// cargo-bundle determines it the same way.
fn target_dir(root: &Path) -> Result<PathBuf> {
    Ok(metadata(root)?.target_directory.into())
}

fn metadata(root: &Path) -> Result<Metadata> {
    MetadataCommand::new()
        .current_dir(root)
        .no_deps()
        .exec()
        .context("reading cargo metadata")
}

fn cargo() -> Command {
    Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

fn cargo_bundle(root: &Path, profile: &str) -> Result<()> {
    let mut cmd = cargo();
    // Only the .app: by default cargo-bundle also builds a .dmg, which would
    // contain the app before it is signed.
    cmd.current_dir(root).args(["bundle", "--format", "osx"]);
    cmd.args(["--profile", profile]);
    run(&mut cmd)
        .context("cargo bundle failed (install it with `cargo install --locked cargo-bundle`)")
}

/// The main executable of the bundle `cargo bundle` creates.
fn bundle_executable(root: &Path, profile: &str) -> Result<PathBuf> {
    let mut dir = target_dir(root)?;
    // The directory of the `dev` profile is the only one not named after it.
    dir.push(if profile == "dev" { "debug" } else { profile });
    Ok(dir
        .join("bundle/osx")
        .join(APP_NAME)
        .join("Contents/MacOS")
        .join(EXECUTABLE))
}

/// Runs `cmd`, failing if it does not exit successfully.
fn run(cmd: &mut Command) -> Result<()> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let status = cmd.status().with_context(|| format!("running {program}"))?;
    if !status.success() {
        bail!("{program} failed: {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_put_into_the_bundle() {
        let dir = env::temp_dir().join(format!("lan-mouse-xtask-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Lan Mouse.icns"), "scaled").unwrap();
        let source = workspace_root().join(MACOS_RESOURCES);
        add_icons(&source, &dir).unwrap();

        let icon = fs::read(dir.join("Lan Mouse.icns")).unwrap();
        assert_eq!(icon, fs::read(source.join("AppIcon.icns")).unwrap());
        assert!(MENUBAR_IMAGES.iter().all(|name| dir.join(name).exists()));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_system_libraries_are_allowed() {
        let otool = "/tmp/lan-mouse:
\t/System/Library/Frameworks/AppKit.framework/Versions/C/AppKit (compatibility version 45.0.0)
\t/opt/homebrew/opt/libgit2/lib/libgit2.1.9.dylib (compatibility version 1.9.0)
\t@rpath/libfoo.dylib (compatibility version 1.0.0)
\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0)
";
        assert_eq!(
            foreign_libraries(otool),
            [
                "/opt/homebrew/opt/libgit2/lib/libgit2.1.9.dylib",
                "@rpath/libfoo.dylib"
            ]
        );
    }
}
