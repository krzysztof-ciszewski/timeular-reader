<h1 align="center">Timeular Reader</h1>
<p align="center">Have you bought the expensive <a href="https://timeular.com/tracker">Timeular tracker</a> and don't want to pay on top of that for their propriatery app? This project is for you. With Timeular Reader you can connnect your tracker to your favourite time tracking app.
</p>

## Installation

Download the executable for your platform from [Releases](https://github.com/krzysztof-ciszewski/timeular-reader/releases):

| Platform | Executable |
| --- | --- |
| Windows x64 | `timeular-reader-windows-x64.exe` |
| Linux x64 | `timeular-reader-linux-x64` |
| macOS Intel | `timeular-reader-macos-x64` |
| macOS Apple Silicon | `timeular-reader-macos-arm64` |

On Linux and macOS, run `chmod +x <downloaded-file>` before running it. You can rename the executable to `timeular-reader` (`timeular-reader.exe` on Windows) to match the commands below.
Linux builds target Ubuntu 22.04 and require glibc 2.35 or newer, D-Bus, and OpenSSL 3 runtime libraries (on Ubuntu: `sudo apt-get install libdbus-1-3 libssl3`).
The executables are not signed or notarized, so Windows or macOS may show a security warning.

### Publishing releases

Publishing a GitHub release (including a prerelease) automatically builds the tagged source and attaches the executables above once each build finishes. Saving a draft does not start a build.
The release tag must include `.github/workflows/release.yml`. Re-running the workflow replaces assets with matching names.
Create releases through the GitHub UI or `gh release create` using your own authentication; releases published by another workflow using `GITHUB_TOKEN` do not trigger this workflow.

## Usage

Run the command to start tracking. If `config.toml` is missing from the executable's directory, setup starts automatically to generate the config and let you label the sides of your device.

```console
timeular-reader
```
Pass `--setup` (or `-s`) to run setup again even when the config file already exists.

You don't have to set up all the sides, press q on a side you don't want to use and config will generate with the ones you set up.

After the initial setup you can modify `config.toml` in the executable's directory.

Only one Timeular tracker is tracked at a time. Scanning pauses while its reader is active; when it disconnects, the active time entry is submitted, scanning resumes, and the application reconnects when the tracker is rediscovered. If connecting or setup fails, scanning resumes after a delay that doubles with each consecutive failure, up to one minute. Disconnects from unrelated Bluetooth devices are ignored, and another tracker is considered only after the active reader stops.

### Project per side
Toggl, Clockify, Hackaru (and the Example handler) can log each side of the tracker to a different project.
During `--setup`, after the default project id, you'll be asked for a project id for every labeled side:
- leave blank to keep the current assignment (or use the default project if there is none),
- enter `-` to remove the side's assignment and fall back to the default project.

Sides without an assignment use the handler's `project_id`. You can also edit the assignments in `config.toml` under the handler's section, using the side number from the `[timeular]` section:
```toml
[[toggl.side_projects]]
side_num = 1
project_id = 123456

[[toggl.side_projects]]
side_num = 2
project_id = 654321
```
For Clockify the `project_id` is a string, e.g. `project_id = "64f1c0..."`.

To control output verbosity you can pass `--verbose` or `-v`, you can add multiple `-vvv` to make it more verbose.

There is also `--quiet`, `-q` mode to mute all output.

Configuration, setup, Bluetooth, and service errors include context about the operation that failed. Time-entry submissions have a 5-second timeout per request attempt and a 30-second total per-entry timeout, including retry delays and all handler phases. Transient request failures and HTTP 429/5xx responses retry up to three attempts with backoff. Valid `Retry-After` headers on retryable responses are honored up to 30 seconds, subject to the total entry deadline; longer delays are capped. Response-body transfer retries are limited to idempotent requests, and permanent 4xx responses are not retried. Submissions run independently of orientation processing until the bounded 100-entry in-memory queue fills; when full, orientation processing waits for queue space rather than dropping entries. Shutdown interrupts that wait and allows a single 15-second grace period for enqueueing final entries and draining the entire queue, then cancels remaining submissions and reports potential entry loss. Cancellation or timeout can interrupt Hackaru between activity start and stop, leaving an unstopped activity. After a final submission failure or per-entry timeout, the worker logs the error and discards the entry; it is not retained for replay when the service recovers. A crash can also lose queued entries; durable queueing is tracked in [#34](https://github.com/krzysztof-ciszewski/timeular-reader/issues/34). An unset or unknown handler is an error; use `--setup` to select one.

Reqwest request errors are also retried within these limits, including malformed HTTP responses, because its public error flags do not distinguish all dropped connections from protocol failures. Invalid URLs and request-builder errors are not retried.

### Toggl
To get your project id and workspace id, on the left panel under Manage, click Projects. Then click on the project name you want to use.
The url should look like this `https://track.toggl.com/{workspace_id}/projects/{project_id}/team`

### Clockify
To generate your api key go to your profile settings on the top right. After scrolling down you'll see an option to generate API Key.

To get your workspace id, in the top right, click Your Workspace, go to Manage then settings, you should have workspace id in the url. 
It should look something like this `https://app.clockify.me/workspaces/{workspace_id}/settings`
> Note project id is optional

To get your project id on the left side, click projects, then click on your projects. The url will contain project id.
Should look something like this `https://app.clockify.me/projects/{project_id}/edit`

### Hackaru
TODO

### Traggo

Traggo is a self-hosted, tag-based time tracker. During setup, provide the full GraphQL endpoint (for example, `http://localhost:3030/graphql`) and a device token generated in Traggo's device settings. Configure tags directly in each side's label as comma-separated `key:value` pairs, for example `project:Client, type:Meeting`. Each side can have multiple tags, including repeated keys; there is no global tag key.

Before tracking, create each tag key in the Traggo UI. Values can be arbitrary and do not need to exist beforehand. For example, to use `activity:gaming`, first create the `activity` tag in the UI; `gaming` does not need to be created.

Whitespace around keys and values is trimmed. Values can contain spaces and additional colons, but commas separate tags. For example, `project:Client, project :Personal` becomes two `project` tags with values `Client` and `Personal`. Empty keys or values and malformed tags are rejected. An empty side label disables tracking for that side, as with the other handlers.

You can set the labels during `--setup` or edit them under `[[timeular.sides]]` in `config.toml`. For example:

```toml
[traggo]
graphql_url = "http://localhost:3030/graphql"
api_token = "your-device-token"

[[timeular.sides]]
side_num = 1
label = "project:Client, type:Meeting"
configurable = true

[[timeular.sides]]
side_num = 2
label = "project:Personal, activity:Reading"
configurable = true
```

If you previously used the global `tag_key`, update each existing label to include its key (for example, change `Work` to `activity:Work`). The old `tag_key` setting is no longer used and can be removed.

### TimeTagger
During setup, provide a TimeTagger API token and the records API URL. For TimeTagger.app, use `https://timetagger.app/api/v2/records`; for a self-hosted instance, use its `/api/v2/records` endpoint.

## Creating your own handler
First you need to create a new mod and register it [here](https://github.com/krzysztof-ciszewski/timeular-reader/blob/ca9ff6f24c9455988dbdd89ffbd9d4c3582f636a/src/handler.rs#L13) let's call it `example`.

You create the mod by creating a file `src/handler/example.rs` and adding `pub mod example;` into the file linked above.
The `example.rs` has to have a public function called `async create_handler(setup: bool, sides: &[Side])`, returning `anyhow::Result<Example>` where `Example` implements [`Handler`](src/tracker/config.rs). `Handler::handle` returns `anyhow::Result<()>`; propagate failures with `?` and add operation-specific context with `anyhow::Context`.
The implementation needs annotation `#[async_trait]`

It is most likely your mod will require some configuration. You can implement everything in the main `example.rs` file, but to keep it clean I recommend declaring new mod `config`.
The config mod will be responsible for creating a default config and saving it to the main config file `config.toml`.

First we need to add `pub mod config;` to `example.rs` and create file `src/handler/example/config.rs`. In `config.rs` we need to create a struct that will hold all the configuration data we will need, let's call it `ExampleConfig`.
> The derives are necessary
```rust
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ExampleConfig {
    base_url: String,
    api_key: String,
}
```

We need to then implement `Default` and `crate::config::Config`.
The `Default` implementation can create the struct with the stuff that doesn't change much, like an API base url. For example:
```rust
impl Default for ExampleConfig {
    fn default() -> Self {
        ExampleConfig {
            base_url: String::from("https://api.example.com"),
            api_key: String::new(),
        }
    }
}
```
The `crate::config::Config` implementation can be empty, it's just about inheriting the type and a lifetime, it can look like this:
```rust
impl<'de> Config<'de> for ExampleConfig {}
```
If you want to save your config the main config file, you need to have a unique key that it will be saved under.

For convenience, you can implement methods for getting and updating the config(from/to a file). Otherwise, you will have to call `crate::config::get_config`, and `crate::config::update_config`.
These functions can look like this:
```rust
const CONFIG_KEY: &str = "example";

pub fn create_config() -> anyhow::Result<ExampleConfig> {
    crate::config::get_config::<ExampleConfig>(CONFIG_KEY)
}

pub fn update_config(config: &ExampleConfig) -> anyhow::Result<()> {
    crate::config::update_config(CONFIG_KEY, config)
}
```

After that we need to register the new handler. In `src/handler.rs` you need to add our mod `Example` to the `Handlers` enum and assign it number.
```diff
pub enum Handlers {
    Toggl = 1,
    Clockify = 2,
    Traggo = 3,
    Hackaru = 4,
+   Example = 5,
}
```
then we need to adjust `TryFrom<u8>`:
```diff
fn try_from(v: u8) -> Result<Self, Self::Error> {
    match v {
        x if x == Handlers::Toggl as u8 => Ok(Handlers::Toggl),
        x if x == Handlers::Clockify as u8 => Ok(Handlers::Clockify),
        x if x == Handlers::Traggo as u8 => Ok(Handlers::Traggo),
        x if x == Handlers::Hackaru as u8 => Ok(Handlers::Hackaru),
+       x if x == Handlers::Example as u8 => Ok(Handlers::Example),
        _ => Err(()),
    }
}
```
same in `TryFrom<&String>`:
```diff
fn try_from(v: &String) -> Result<Self, Self::Error> {
        match v.as_str() {
            "toggl" => Ok(Handlers::Toggl),
            "clockify" => Ok(Handlers::Clockify),
            "traggo" => Ok(Handlers::Traggo),
            "hackaru" => Ok(Handlers::Hackaru),
+           "example" => Ok(Handlers::Example),
            _ => Err(()),
        }
    }

```
The last thing to do is to adjust factory method, in `get_handler`:
```diff
pub async fn get_handler(setup: bool, config: &TimeularConfig) -> anyhow::Result<Box<dyn Handler>> {
    match config.handler.as_str() {
        "toggl" => Ok(Box::new(toggl::create_handler(setup, &config.sides).await?)),
        "hackaru" => Ok(Box::new(hackaru::create_handler(setup, &config.sides).await?)),
        "clockify" => Ok(Box::new(clockify::create_handler(setup, &config.sides).await?)),
        "traggo" => Ok(Box::new(traggo::create_handler(setup, &config.sides).await?)),
        "timetagger" => Ok(Box::new(timetagger::create_handler(setup).await?)),
+       "example" => Ok(Box::new(example::create_handler(setup, &config.sides).await?)),
        handler => anyhow::bail!("unknown time-tracking handler: {handler}"),
    }
}
```
I have added the example tracker to the repository, you can base your module on that.

## Build
Timeular Reader requires Rust 1.78 or newer. Platform build prerequisites:

- **Windows:** Visual Studio 2022 Build Tools with the MSVC C++ toolchain and Windows 11 SDK.
- **Linux (Debian/Ubuntu):** `libdbus-1-dev` and `pkg-config`.
- **macOS:** Xcode Command Line Tools.

Then run:

```console
cargo build
```
