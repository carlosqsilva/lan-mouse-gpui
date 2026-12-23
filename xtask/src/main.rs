//! Build and packaging tasks, run with `cargo xtask <command>`.

mod icon;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail};
use cargo_metadata::{Metadata, MetadataCommand};
use clap::{Parser, Subcommand};

/// Where `[package.metadata.bundle]` in Cargo.toml expects the macOS icon. This
/// is relative to the workspace root, not to the cargo target directory.
/// cargo-bundle uses the first SVG that exists, so it has to be listed before
/// the app SVG, which the Linux packages fall back to.
const MACOS_SVG: &str = "target/icon-macos.svg";
const SVG: &str = "resources/de.feschber.LanMouse.svg";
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
    /// Build the macOS app bundle: generate the icon, run `cargo bundle` and
    /// sign it.
    BundleMacos {
        /// Build in release mode.
        #[arg(long)]
        release: bool,
        /// Target triple to build for.
        #[arg(long)]
        target: Option<String>,
    },
    /// Generate the macOS icon (.svg) and, next to it, the menu bar template
    /// image (menubar-template.png) from the app SVG.
    Icon {
        /// The SVG to start from [default: the Lan Mouse icon].
        #[arg(long)]
        svg: Option<PathBuf>,
        /// The macOS icon to write [default: target/icon-macos.svg].
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    let root = workspace_root();
    match Cli::parse().command {
        Task::BundleMacos { release, target } => {
            // Fail before building anything.
            if !cfg!(target_os = "macos") {
                bail!("bundle-macos only runs on macOS");
            }
            icon::make(&root.join(SVG), &root.join(MACOS_SVG))?;
            cargo_bundle(&root, release, target.as_deref())?;
            let exec_path = bundle_executable(&root, release, target.as_deref())?;
            let app = app_bundle(&exec_path)?;
            check_libraries(&exec_path)?;
            move_menubar_image(app)?;
            sign(app)
        }
        Task::Icon { svg, out } => icon::make(
            &svg.unwrap_or_else(|| root.join(SVG)),
            &out.unwrap_or_else(|| root.join(MACOS_SVG)),
        ),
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

/// cargo-bundle keeps the source path of resources, but the app looks for the
/// menu bar image directly in `Contents/Resources`.
fn move_menubar_image(app: &Path) -> Result<()> {
    let resources = app.join("Contents/Resources");
    let nested = resources.join("target");
    fs::rename(
        nested.join("menubar-template.png"),
        resources.join("menubar-template.png"),
    )
    .context("moving the menu bar image")?;
    fs::remove_dir(&nested).with_context(|| format!("removing {}", nested.display()))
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

fn cargo_bundle(root: &Path, release: bool, target: Option<&str>) -> Result<()> {
    let mut cmd = cargo();
    // Only the .app: by default cargo-bundle also builds a .dmg, which would
    // contain the app before it is signed.
    cmd.current_dir(root).args(["bundle", "--format", "osx"]);
    if release {
        cmd.arg("--release");
    }
    if let Some(target) = target {
        cmd.args(["--target", target]);
    }
    run(&mut cmd)
        .context("cargo bundle failed (install it with `cargo install --locked cargo-bundle`)")
}

/// The main executable of the bundle `cargo bundle` creates.
fn bundle_executable(root: &Path, release: bool, target: Option<&str>) -> Result<PathBuf> {
    let mut dir = target_dir(root)?;
    if let Some(target) = target {
        dir.push(target);
    }
    dir.push(if release { "release" } else { "debug" });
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
