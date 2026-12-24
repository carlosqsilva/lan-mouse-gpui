use env_logger::Env;
use input_capture::InputCaptureError;
use input_emulation::InputEmulationError;
#[cfg(feature = "gpui")]
use lan_mouse::config::local_commit;
use lan_mouse::{
    capture_test,
    config::{self, Command, Config, ConfigError},
    emulation_test,
    service::{Service, ServiceError},
};
use lan_mouse_cli::CliError;
use lan_mouse_ipc::{IpcError, IpcListenerCreationError};
use std::{future::Future, io, process};
#[cfg(feature = "gpui")]
use std::{
    thread,
    time::{Duration, Instant},
};
use thiserror::Error;
use tokio::task::LocalSet;

#[derive(Debug, Error)]
enum LanMouseError {
    #[error(transparent)]
    Service(#[from] ServiceError),
    #[error(transparent)]
    IpcError(#[from] IpcError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Capture(#[from] InputCaptureError),
    #[error(transparent)]
    Emulation(#[from] InputEmulationError),
    #[error(transparent)]
    Cli(#[from] CliError),
}

fn main() {
    // init logging
    // zbus logs every message of its handshake
    let env = Env::default().filter_or("LAN_MOUSE_LOG_LEVEL", "info,zbus=warn,tracing=warn");
    env_logger::init_from_env(env);

    if let Err(e) = run() {
        log::error!("{e}");
        process::exit(1);
    }
}

fn run() -> Result<(), LanMouseError> {
    let config = config::Config::new()?;
    match config.command() {
        Some(command) => match command {
            Command::TestEmulation(args) => run_async(emulation_test::run(config, args))?,
            Command::TestCapture(args) => run_async(capture_test::run(config, args))?,
            Command::Cli(cli_args) => run_async(lan_mouse_cli::run(cli_args))?,
            Command::Daemon => {
                // if daemon is specified we run the service
                match run_async(run_service(config)) {
                    Err(LanMouseError::Service(ServiceError::IpcListen(
                        IpcListenerCreationError::AlreadyRunning,
                    ))) => log::info!("service already running!"),
                    r => r?,
                }
            }
        },
        None => {
            //  otherwise start the service as a child process and
            //  run a frontend
            #[cfg(feature = "gpui")]
            {
                let commit = String::from_utf8_lossy(&local_commit()).into_owned();
                lan_mouse_gpui::run(OwnedService::default(), commit)?;
            }
            #[cfg(not(feature = "gpui"))]
            {
                // run daemon if there is no frontend
                match run_async(run_service(config)) {
                    Err(LanMouseError::Service(ServiceError::IpcListen(
                        IpcListenerCreationError::AlreadyRunning,
                    ))) => log::info!("service already running!"),
                    r => r?,
                }
            }
        }
    }

    Ok(())
}

fn run_async<F, E>(f: F) -> Result<(), LanMouseError>
where
    F: Future<Output = Result<(), E>>,
    LanMouseError: From<E>,
{
    // create single threaded tokio runtime
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;

    // run async event loop
    Ok(runtime.block_on(LocalSet::new().run_until(f))?)
}

/// The service if it was started by this process, as opposed to e.g. systemd.
#[cfg(feature = "gpui")]
#[derive(Default)]
struct OwnedService {
    child: Option<process::Child>,
}

#[cfg(feature = "gpui")]
impl OwnedService {
    /// does nothing if any service is already running
    fn start(&mut self) -> Result<(), io::Error> {
        if lan_mouse_ipc::is_service_running() {
            log::info!("daemon already running, connecting to existing instance");
            return Ok(());
        }
        // reaps a service that exited by itself
        self.stop()?;
        self.child = Some(start_service()?);
        Ok(())
    }

    fn stop(&mut self) -> Result<(), io::Error> {
        self.child.take().map_or(Ok(()), stop_service)
    }
}

#[cfg(feature = "gpui")]
impl lan_mouse_gpui::Service for OwnedService {
    fn is_owned(&self) -> bool {
        self.child.is_some()
    }

    fn start(&mut self) -> Result<(), io::Error> {
        self.start()
    }

    fn stop(&mut self) -> Result<(), io::Error> {
        self.stop()
    }
}

/// gives the service a chance to terminate gracefully, e.g. to release pressed keys
#[cfg(feature = "gpui")]
fn stop_service(mut service: process::Child) -> Result<(), io::Error> {
    const TIMEOUT: Duration = Duration::from_secs(5);

    // must not signal a process that was already reaped, its pid may be reused
    if service.try_wait()?.is_some() {
        return Ok(());
    }
    unsafe {
        libc::kill(service.id() as libc::pid_t, libc::SIGINT);
    }
    let start = Instant::now();
    while start.elapsed() < TIMEOUT {
        if service.try_wait()?.is_some() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    log::warn!("service did not terminate after {TIMEOUT:?}, killing it");
    service.kill()?;
    service.wait()?;
    Ok(())
}

#[cfg(feature = "gpui")]
fn start_service() -> Result<process::Child, io::Error> {
    let mut command = process::Command::new(std::env::current_exe()?);
    command
        .args(std::env::args().skip(1))
        .arg("--wait-for-window")
        .arg("daemon");
    // Also stops it if the frontend is killed: without a window and tray icon,
    // nobody would notice that it is still running.
    #[cfg(target_os = "linux")]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            match libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGINT as libc::c_ulong) {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            }
        });
    }
    command.spawn()
}

async fn run_service(config: Config) -> Result<(), ServiceError> {
    #[cfg(target_os = "macos")]
    lan_mouse::accessibility::exit_when_revoked();
    let release_bind = config.release_bind();
    let config_path = config.config_path().to_owned();
    let mut service = Service::new(config).await?;
    log::info!("using config: {config_path:?}");
    log::info!("Press {release_bind:?} to release the mouse");
    service.run().await?;
    log::info!("service exited!");
    Ok(())
}
