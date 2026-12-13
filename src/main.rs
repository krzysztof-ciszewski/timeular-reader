extern crate core;

use std::collections::HashSet;
use std::hash::Hash;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use btleplug::api::{Central, CentralEvent, Manager as _, Peripheral, ScanFilter};
use btleplug::platform::{Adapter, Manager, PeripheralId};
use clap::Parser;
use futures::stream::StreamExt;
use log::{debug, error, LevelFilter};
use simplelog::{info, ColorChoice, ConfigBuilder, TermLogger, TerminalMode};
use tokio::{
    sync::watch,
    task::{JoinError, JoinHandle},
};

use crate::tracker::reader::{self, TrackingSession};

pub mod config;
pub mod handler;
#[cfg(test)]
mod test_support;
pub mod tracker;

enum DeviceEvent<Id> {
    Discovered(Id),
    TrackerIdentified(Id),
    NotATracker(Id),
    Disconnected(Id),
    ReaderStopped(Id),
}

enum DeviceEventAction<Id> {
    Inspect(Id),
    StartReader(Id),
    Stop,
    ResumeScan,
    Ignore,
}

/// Most devices remembered as not being trackers. Devices that rotate their address show
/// up as new devices again and again, so the list is emptied when it reaches this size;
/// the cost is only checking each nearby device's name once more.
const MAX_NOT_TRACKERS: usize = 1024;

struct TrackedDevices<Id> {
    id: Option<Id>,
    /// Devices whose advertised name shows they are not trackers. Nearby devices send
    /// DeviceUpdated on every advertisement, so without this each one would be looked up
    /// and have its properties read again and again.
    not_trackers: HashSet<Id>,
}

impl<Id: Eq + Hash + Clone> TrackedDevices<Id> {
    fn new() -> Self {
        Self {
            id: None,
            not_trackers: HashSet::new(),
        }
    }

    fn handle_event(&mut self, event: DeviceEvent<Id>) -> DeviceEventAction<Id> {
        match event {
            DeviceEvent::Discovered(_) if self.id.is_some() => DeviceEventAction::Ignore,
            DeviceEvent::Discovered(id) if self.not_trackers.contains(&id) => {
                DeviceEventAction::Ignore
            }
            DeviceEvent::Discovered(id) => DeviceEventAction::Inspect(id),
            DeviceEvent::NotATracker(id) => {
                if self.not_trackers.len() >= MAX_NOT_TRACKERS {
                    self.not_trackers.clear();
                }
                self.not_trackers.insert(id);
                DeviceEventAction::Ignore
            }
            DeviceEvent::TrackerIdentified(id) if self.id.is_none() => {
                // Scanning stops while the tracker is in use, so start the next scan fresh.
                self.not_trackers.clear();
                self.id = Some(id.clone());
                DeviceEventAction::StartReader(id)
            }
            DeviceEvent::TrackerIdentified(_) => DeviceEventAction::Ignore,
            DeviceEvent::Disconnected(id) if self.id.as_ref() == Some(&id) => {
                DeviceEventAction::Stop
            }
            DeviceEvent::Disconnected(_) => DeviceEventAction::Ignore,
            DeviceEvent::ReaderStopped(id) if self.id.as_ref() == Some(&id) => {
                self.id = None;
                DeviceEventAction::ResumeScan
            }
            DeviceEvent::ReaderStopped(_) => DeviceEventAction::Ignore,
        }
    }
}

const INITIAL_RECONNECT_DELAY: Duration = Duration::from_secs(1);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(60);

/// Delays rescanning after reader failures so a tracker that fails the same way every time
/// (for example, an invalid handler config) is not reconnected in a tight loop.
struct ReconnectBackoff {
    consecutive_failures: u32,
}

impl ReconnectBackoff {
    fn new() -> Self {
        Self {
            consecutive_failures: 0,
        }
    }

    fn delay_after_reader_stopped(&mut self, failed: bool) -> Duration {
        if !failed {
            self.consecutive_failures = 0;
            return Duration::ZERO;
        }
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let exponent = (self.consecutive_failures - 1).min(16);
        INITIAL_RECONNECT_DELAY
            .saturating_mul(2u32.pow(exponent))
            .min(MAX_RECONNECT_DELAY)
    }
}

struct ReaderOutcome {
    session: Option<Arc<TrackingSession>>,
    failed: bool,
}

struct ActiveReader {
    id: PeripheralId,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<ReaderOutcome>,
}

/// Waits for the active reader's task, including one that panicked.
async fn join_active_reader(
    active_reader: &mut Option<ActiveReader>,
) -> Result<ReaderOutcome, JoinError> {
    match active_reader {
        Some(active_reader) => (&mut active_reader.task).await,
        None => std::future::pending().await,
    }
}

#[derive(Parser, Debug)]
#[clap(about, long_about = None)]
struct CliArgs {
    /// Run setup even if config.toml already exists.
    #[clap(short, long, action)]
    setup: bool,
    #[clap(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
    #[clap(short, long, action)]
    quiet: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli_args = CliArgs::parse();

    create_logger(&cli_args.verbose, cli_args.quiet)?;

    let config_path = config::get_config_path()?;
    let setup = should_setup(cli_args.setup, &config_path)
        .with_context(|| format!("failed to check config file {}", config_path.display()))?;
    debug!("{}", setup);
    let adapter = Arc::new(get_adapter().await?);
    let mut events = adapter.events().await?;

    info!("Looking for Timeular Tracker");

    adapter.start_scan(ScanFilter::default()).await?;

    let mut active_reader: Option<ActiveReader> = None;
    let mut session: Option<Arc<TrackingSession>> = None;
    let mut last_tracker: Option<PeripheralId> = None;
    let mut scan_active = true;
    let mut tracked_devices = TrackedDevices::new();
    let mut reconnect_backoff = ReconnectBackoff::new();
    let resume_scan = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(resume_scan);
    let mut resume_scan_pending = false;
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    let mut shutdown_error = None;

    loop {
        let action = tokio::select! {
            signal_result = &mut ctrl_c => {
                match signal_result {
                    Ok(()) => info!("Shutdown requested"),
                    Err(error) => {
                        shutdown_error = Some(anyhow::Error::new(error).context("failed to listen for Ctrl+C"));
                    }
                }
                break;
            }
            joined = join_active_reader(&mut active_reader), if active_reader.is_some() => {
                let finished = active_reader.take().expect("only an active reader can finish");
                let outcome = joined.unwrap_or_else(|error| {
                    error!("Tracker reader task failed: {error}");
                    ReaderOutcome { session: None, failed: true }
                });
                if outcome.session.is_some() {
                    session = outcome.session;
                }

                if matches!(
                    tracked_devices.handle_event(DeviceEvent::ReaderStopped(finished.id.clone())),
                    DeviceEventAction::ResumeScan
                ) {
                    let delay = reconnect_backoff.delay_after_reader_stopped(outcome.failed);
                    if !delay.is_zero() {
                        info!("Retrying tracker connection in {}s", delay.as_secs());
                    }
                    resume_scan
                        .as_mut()
                        .reset(tokio::time::Instant::now() + delay);
                    resume_scan_pending = true;
                    last_tracker = Some(finished.id);
                }
                continue;
            }
            () = &mut resume_scan, if resume_scan_pending => {
                resume_scan_pending = false;
                info!("Looking for Timeular Tracker");
                adapter.start_scan(ScanFilter::default()).await
                    .context("failed to restart Bluetooth scan")?;
                scan_active = true;
                // A tracker that is still connected does not advertise, so scanning alone
                // would never find it again.
                match last_tracker.take() {
                    Some(id) if is_connected(&adapter, &id).await => {
                        info!("Tracker is still connected, reusing the connection");
                        tracked_devices.handle_event(DeviceEvent::Discovered(id))
                    }
                    _ => continue,
                }
            }
            event = events.next() => {
                let Some(event) = event else {
                    break;
                };
                match event {
                    // btleplug reports a peripheral it already knows as DeviceUpdated, so a
                    // tracker coming back after a disconnect never produces DeviceDiscovered.
                    CentralEvent::DeviceDiscovered(id) | CentralEvent::DeviceUpdated(id) => {
                        if !scan_active {
                            continue;
                        }
                        tracked_devices.handle_event(DeviceEvent::Discovered(id))
                    }
                    CentralEvent::DeviceDisconnected(id) => {
                        tracked_devices.handle_event(DeviceEvent::Disconnected(id))
                    }
                    _ => continue,
                }
            }
        };
        match action {
            DeviceEventAction::Inspect(id) => {
                let per = match adapter.peripheral(&id).await {
                    Ok(per) => per,
                    Err(_) => {
                        continue;
                    }
                };
                // A device without a name yet is checked again later: its name can arrive
                // in a later advertisement or scan response.
                let name = match get_name(&per).await {
                    Ok(per) => per,
                    Err(_) => {
                        continue;
                    }
                };
                if !name.to_lowercase().contains("timeular") {
                    tracked_devices.handle_event(DeviceEvent::NotATracker(id));
                    continue;
                }
                if let DeviceEventAction::StartReader(id) =
                    tracked_devices.handle_event(DeviceEvent::TrackerIdentified(id))
                {
                    adapter
                        .stop_scan()
                        .await
                        .context("failed to stop Bluetooth scan after finding tracker")?;
                    scan_active = false;
                    active_reader = Some(spawn_reader(id, &adapter, session.clone(), setup));
                }
            }
            DeviceEventAction::StartReader(_) => {
                unreachable!("reader starts are only requested after tracker identification")
            }
            DeviceEventAction::Stop => {
                info!("Tracker disconnected");
                if let Some(active_reader) = &active_reader {
                    active_reader.shutdown.send_replace(true);
                }
            }
            DeviceEventAction::ResumeScan => {}
            DeviceEventAction::Ignore => {}
        }
    }

    if let Some(active_reader) = active_reader {
        active_reader.shutdown.send_replace(true);
        if let Err(error) = active_reader.task.await {
            error!("Tracker reader task failed: {error}");
        }
    }

    if scan_active {
        adapter
            .stop_scan()
            .await
            .context("failed to stop Bluetooth scan during shutdown")?;
    }

    match shutdown_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn should_setup(requested: bool, config_path: &Path) -> std::io::Result<bool> {
    Ok(requested || !config_path.try_exists()?)
}

/// Starts reading `id`. Setup and handler prompts run only until the first successful
/// connection fills in the session; later readers reuse it.
fn spawn_reader(
    id: PeripheralId,
    adapter: &Arc<Adapter>,
    session: Option<Arc<TrackingSession>>,
    setup: bool,
) -> ActiveReader {
    info!("Connecting to tracker...");

    let adapter = adapter.clone();
    let task_id = id.clone();
    let (shutdown, shutdown_rx) = watch::channel(false);

    let task = tokio::spawn(async move {
        let mut session = session;
        let failed =
            match reader::read_tracker(task_id, adapter, &mut session, setup, shutdown_rx).await {
                Ok(()) => false,
                Err(error) => {
                    error!("Tracker reader stopped: {error:#}");
                    true
                }
            };
        ReaderOutcome { session, failed }
    });

    ActiveReader { id, shutdown, task }
}

async fn is_connected(adapter: &Adapter, id: &PeripheralId) -> bool {
    match adapter.peripheral(id).await {
        Ok(peripheral) => peripheral.is_connected().await.unwrap_or(false),
        Err(_) => false,
    }
}

async fn get_adapter() -> Result<Adapter> {
    let adapters = Manager::new()
        .await
        .context("failed to initialize Bluetooth manager")?
        .adapters()
        .await
        .context("failed to enumerate Bluetooth adapters")?;
    adapters.into_iter().next().context(
        "no Bluetooth adapter found; make sure Bluetooth is enabled and an adapter is available",
    )
}

async fn get_name(per: &impl Peripheral) -> Result<String> {
    let properties = per
        .properties()
        .await
        .context("failed to read Bluetooth device properties")?
        .context("Bluetooth device has no properties")?;
    properties
        .local_name
        .context("Bluetooth device has no local name")
}

fn create_logger(verbosity: &u8, quiet: bool) -> Result<()> {
    let mut config_builder = ConfigBuilder::default();
    let mut level_filter = LevelFilter::Info;

    match verbosity {
        0 => {}
        1 => {
            config_builder.add_filter_allow(String::from("timeular_reader"));
            config_builder.add_filter_allow(String::from("reqwest"));
            level_filter = LevelFilter::Debug;
        }
        _ => {
            level_filter = LevelFilter::Trace;
        }
    }
    if quiet {
        level_filter = LevelFilter::Off;
    }

    TermLogger::init(
        level_filter,
        config_builder.build(),
        TerminalMode::Mixed,
        ColorChoice::Auto,
    )
    .context("failed to initialize application logger")
}

#[cfg(test)]
mod tests {
    use super::{
        should_setup, DeviceEvent, DeviceEventAction, ReconnectBackoff, TrackedDevices,
        MAX_NOT_TRACKERS, MAX_RECONNECT_DELAY,
    };
    use std::{
        env, fs,
        time::{Duration, SystemTime},
    };

    #[test]
    fn reconnect_backoff_doubles_after_failures_caps_and_resets_after_success() {
        let mut backoff = ReconnectBackoff::new();

        let delays: Vec<u64> = (0..8)
            .map(|_| backoff.delay_after_reader_stopped(true).as_secs())
            .collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 32, 60, 60]);

        assert_eq!(backoff.delay_after_reader_stopped(false), Duration::ZERO);
        assert_eq!(
            backoff.delay_after_reader_stopped(true),
            Duration::from_secs(1)
        );

        backoff.consecutive_failures = u32::MAX;
        assert_eq!(
            backoff.delay_after_reader_stopped(true),
            MAX_RECONNECT_DELAY
        );
    }

    #[test]
    fn a_clean_reader_stop_rescans_immediately() {
        assert_eq!(
            ReconnectBackoff::new().delay_after_reader_stopped(false),
            Duration::ZERO
        );
    }

    #[test]
    fn disconnect_stops_the_selected_tracker_until_its_reader_finishes() {
        let mut devices = TrackedDevices::new();
        assert!(matches!(
            devices.handle_event(DeviceEvent::TrackerIdentified(42)),
            DeviceEventAction::StartReader(42)
        ));

        assert!(matches!(
            devices.handle_event(DeviceEvent::Disconnected(42)),
            DeviceEventAction::Stop
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::Disconnected(42)),
            DeviceEventAction::Stop
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(7)),
            DeviceEventAction::Ignore
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::ReaderStopped(42)),
            DeviceEventAction::ResumeScan
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(7)),
            DeviceEventAction::Inspect(7)
        ));
    }

    #[test]
    fn unrelated_disconnect_is_ignored() {
        let mut devices = TrackedDevices::new();
        assert!(matches!(
            devices.handle_event(DeviceEvent::TrackerIdentified(42)),
            DeviceEventAction::StartReader(42)
        ));

        assert!(matches!(
            devices.handle_event(DeviceEvent::Disconnected(7)),
            DeviceEventAction::Ignore
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(7)),
            DeviceEventAction::Ignore
        ));
    }

    #[test]
    fn only_one_distinct_tracker_is_selected_until_its_reader_stops() {
        let mut devices = TrackedDevices::new();
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(42)),
            DeviceEventAction::Inspect(42)
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::TrackerIdentified(42)),
            DeviceEventAction::StartReader(42)
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(7)),
            DeviceEventAction::Ignore
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::TrackerIdentified(7)),
            DeviceEventAction::Ignore
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::ReaderStopped(42)),
            DeviceEventAction::ResumeScan
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(7)),
            DeviceEventAction::Inspect(7)
        ));
    }

    #[test]
    fn devices_ruled_out_by_name_are_not_inspected_again() {
        let mut devices = TrackedDevices::new();
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(7)),
            DeviceEventAction::Inspect(7)
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::NotATracker(7)),
            DeviceEventAction::Ignore
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(7)),
            DeviceEventAction::Ignore
        ));

        // Other devices, and the scan resuming after a reader stops, are unaffected.
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(42)),
            DeviceEventAction::Inspect(42)
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::TrackerIdentified(42)),
            DeviceEventAction::StartReader(42)
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::ReaderStopped(42)),
            DeviceEventAction::ResumeScan
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(42)),
            DeviceEventAction::Inspect(42)
        ));
    }

    #[test]
    fn finding_a_tracker_forgets_devices_ruled_out_earlier() {
        let mut devices = TrackedDevices::new();
        devices.handle_event(DeviceEvent::NotATracker(7));
        devices.handle_event(DeviceEvent::TrackerIdentified(42));
        devices.handle_event(DeviceEvent::ReaderStopped(42));

        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(7)),
            DeviceEventAction::Inspect(7)
        ));
    }

    #[test]
    fn the_ruled_out_list_is_emptied_when_it_reaches_its_cap() {
        let mut devices = TrackedDevices::new();
        for id in 0..MAX_NOT_TRACKERS {
            devices.handle_event(DeviceEvent::NotATracker(id));
        }
        assert_eq!(devices.not_trackers.len(), MAX_NOT_TRACKERS);
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(0)),
            DeviceEventAction::Ignore
        ));

        devices.handle_event(DeviceEvent::NotATracker(MAX_NOT_TRACKERS));

        assert_eq!(devices.not_trackers.len(), 1);
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(0)),
            DeviceEventAction::Inspect(0)
        ));
        assert!(matches!(
            devices.handle_event(DeviceEvent::Discovered(MAX_NOT_TRACKERS)),
            DeviceEventAction::Ignore
        ));
    }

    #[test]
    fn disconnect_handling_does_not_request_device_inspection() {
        let mut devices = TrackedDevices::new();
        assert!(matches!(
            devices.handle_event(DeviceEvent::TrackerIdentified(42)),
            DeviceEventAction::StartReader(42)
        ));
        let mut peripheral_lookups = 0;
        let mut name_lookups = 0;

        let action = devices.handle_event(DeviceEvent::Disconnected(42));
        if matches!(action, DeviceEventAction::Inspect(_)) {
            peripheral_lookups += 1;
            name_lookups += 1;
        }

        assert!(matches!(action, DeviceEventAction::Stop));
        assert_eq!(peripheral_lookups, 0);
        assert_eq!(name_lookups, 0);
    }

    #[test]
    fn setup_defaults_to_missing_config_and_can_be_forced() {
        let unique = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let config_path = env::temp_dir().join(format!(
            "timeular-reader-config-{}-{unique}.toml",
            std::process::id()
        ));

        assert!(should_setup(false, &config_path).unwrap());
        assert!(should_setup(true, &config_path).unwrap());
        assert!(!config_path.try_exists().unwrap());

        fs::write(&config_path, "").unwrap();
        let automatic = should_setup(false, &config_path);
        let explicit = should_setup(true, &config_path);
        fs::remove_file(&config_path).unwrap();

        assert!(!automatic.unwrap());
        assert!(explicit.unwrap());
    }
}
