//! Run Sand test entry points on a disposable vanilla server.
use anyhow::{Context, Result, bail, ensure};
use sand_lang::{Analysis, TestInput, TestInputAction};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) fn run(
    analysis: &Analysis,
    jar: Option<PathBuf>,
    client: Option<PathBuf>,
    accept_eula: bool,
    timeout: Duration,
) -> Result<()> {
    ensure!(
        accept_eula,
        "pass --accept-eula to run the vanilla Minecraft server"
    );
    ensure!(
        client.is_some() || analysis.tests.iter().all(|test| test.players == 0),
        "tests requesting players need a fixture client executable passed with --client"
    );
    let client = client
        .map(std::fs::canonicalize)
        .transpose()
        .context("open fixture client executable")?;
    let mut pack = analysis.compile().map_err(|errors| {
        for error in &errors {
            eprint!("{}", error.render(&analysis.package));
        }
        anyhow::anyhow!("test pack compilation failed")
    })?;
    let namespace = &analysis
        .pack
        .as_ref()
        .expect("compiled pack metadata")
        .namespace;
    let jar = match jar {
        Some(jar) => jar.canonicalize().context("open test server JAR")?,
        None => {
            sand_build::ensure_server_jar(pack.target.strip_suffix(".0").unwrap_or(&pack.target))?
        }
    };
    let root = tempfile::tempdir()?;
    let path = root.path().canonicalize()?;
    let datapack = path.join("world/datapacks").join(namespace);
    let probes = ReloadProbes::install(namespace, &datapack, &mut pack.resources)?;
    crate::build::publication::publish_pack(&datapack, &pack.resources)?;
    let mut server = TestServer::start(&path, &jar)?;
    let mut version = None;
    let mut startup_errors = Vec::new();
    server.wait_for(timeout, "server startup", |line| {
        if let Some((_, release)) = line.split_once("Starting minecraft server version ") {
            version = Some(release.trim().to_owned());
        }
        if line.contains("/ERROR]") {
            startup_errors.push(line.to_owned());
        }
        line.contains("Done (") && line.contains("For help")
    })?;
    ensure!(
        startup_errors.is_empty(),
        "Minecraft reported a test datapack startup error\n{}",
        startup_errors.join("\n")
    );
    let found = version.context("could not identify the Minecraft server version")?;
    let release = sand::version::MinecraftVersion::parse(&found)?;
    let expected = sand::version::MinecraftVersion::parse(&pack.target)?;
    ensure!(
        release.components() == expected.components(),
        "test server is Minecraft {found}, but the pack targets {}",
        pack.target
    );

    // Keep a deterministic origin available for tests that summon entities or
    // set blocks, even while there are no connected players.
    server.load_origin(timeout)?;

    let mut failed = 0;
    for (index, test) in analysis.tests.iter().enumerate() {
        let mut clients = TestClients::default();
        if let Some(client) = &client {
            for player in 1..=test.players {
                clients.connect(
                    &mut server,
                    client,
                    &path,
                    FixtureConnection {
                        version: &found,
                        player: format!("SandTest{}_{player}", index + 1),
                        input: !test.input.is_empty(),
                    },
                    timeout,
                )?;
            }
        }
        if test.ticks.is_some() {
            server.send("tick freeze")?;
        }
        if let Some(setup) = &test.setup {
            server.send(&format!(
                "execute in minecraft:overworld positioned 0 80 0 run function {setup}"
            ))?;
        }
        if test.reload {
            server.reload(&probes, index + 1, test.ticks.is_some(), timeout)?;
        }
        if let Some(ticks) = test.ticks {
            let mut elapsed = 0;
            for input in &test.input {
                server.step(input.tick - elapsed, timeout)?;
                elapsed = input.tick;
                clients.action(&mut server, input, timeout)?;
            }
            server.step(ticks - elapsed, timeout)?;
        }
        let pass = format!(" __SAND_TEST_{index}_PASS__");
        let fail = format!(" __SAND_TEST_{index}_FAIL__");
        let done = format!("__SAND_TEST_{index}_DONE__");
        let done_suffix = format!(" {done}");
        server.send(&format!(
            "execute in minecraft:overworld positioned 0 80 0 run function {}",
            test.runner
        ))?;
        server.send(&format!("say {done}"))?;
        let mut passed = false;
        let mut completed = false;
        let mut failed_assertion = None;
        server.wait_for(timeout, &test.name, |line| {
            if line.ends_with(&pass) || line.ends_with(&fail) {
                passed = line.ends_with(&pass);
                completed = true;
            }
            if let Some(location) = line
                .rsplit_once(" __SAND_ASSERT_")
                .and_then(|(_, suffix)| suffix.strip_suffix("__"))
            {
                failed_assertion = location.split_once('_').and_then(|(file, offset)| {
                    Some((file.parse::<usize>().ok()?, offset.parse::<usize>().ok()?))
                });
            }
            line.ends_with(&done_suffix)
        })?;
        clients.disconnect(&mut server, timeout)?;
        if test.ticks.is_some() {
            server.send("tick unfreeze")?;
        }
        if completed && passed {
            println!("ok {}", test.name);
        } else {
            failed += 1;
            let assertion = failed_assertion.and_then(|(file, offset)| {
                let source = analysis.package.files.get(file)?;
                source.text.get(..offset)?;
                Some((source, offset))
            });
            let (source, offset) =
                assertion.unwrap_or((&analysis.package.files[test.file.0], test.span.start));
            let line = source.lines.chars(offset).line + 1;
            let reason = if assertion.is_some() {
                "assertion failed"
            } else if completed {
                "returned false"
            } else {
                "did not finish"
            };
            eprintln!(
                "FAILED {} ({}:{line}, {reason})",
                test.name,
                source.path.display()
            );
        }
    }
    server.stop(timeout)?;
    println!("{} passed, {failed} failed", analysis.tests.len() - failed);
    if failed > 0 {
        bail!("{failed} Sand test(s) failed");
    }
    Ok(())
}

struct TestServer {
    port: u16,
    child: Child,
    input: ChildStdin,
    output: Receiver<String>,
    recent: VecDeque<String>,
}

struct ReloadProbes {
    query_id: String,
    query_path: PathBuf,
    load_path: PathBuf,
}

impl ReloadProbes {
    fn install(
        namespace: &str,
        pack: &Path,
        resources: &mut std::collections::BTreeMap<String, Vec<u8>>,
    ) -> Result<Self> {
        let query = format!("data/{namespace}/function/sand.lang_test/reload_query.mcfunction");
        let load = format!("data/{namespace}/function/sand.lang_test/reload_load.mcfunction");
        let tag = resources
            .entry("data/minecraft/tags/function/load.json".into())
            .or_insert_with(|| br#"{"values":[]}"#.to_vec());
        let mut value: serde_json::Value = serde_json::from_slice(tag)?;
        value["values"]
            .as_array_mut()
            .context("invalid emitted load tag")?
            .push(serde_json::json!(format!(
                "{namespace}:sand.lang_test/reload_load"
            )));
        *tag = serde_json::to_vec(&value)?;
        resources.insert(query.clone(), probe_command("resource", 0).into_bytes());
        resources.insert(load.clone(), probe_command("load", 0).into_bytes());
        Ok(Self {
            query_id: format!("{namespace}:sand.lang_test/reload_query"),
            query_path: pack.join(query),
            load_path: pack.join(load),
        })
    }

    fn update(&self, generation: usize) -> Result<()> {
        for (path, kind) in [(&self.query_path, "resource"), (&self.load_path, "load")] {
            let temporary = path.with_extension("tmp");
            std::fs::write(&temporary, probe_command(kind, generation))?;
            std::fs::rename(&temporary, path)?;
        }
        Ok(())
    }
}

fn probe_token(kind: &str, generation: usize) -> String {
    format!("__SAND_TEST_RELOAD_{kind}_{generation}__")
}

fn probe_command(kind: &str, generation: usize) -> String {
    format!("say {}\n", probe_token(kind, generation))
}

impl TestServer {
    fn start(root: &Path, jar: &Path) -> Result<Self> {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = socket.local_addr()?.port();
        std::fs::write(root.join("eula.txt"), "eula=true\n")?;
        let flat = serde_json::json!({
            "biome": "minecraft:plains",
            "layers": [{ "block": "minecraft:bedrock", "height": 1 }],
        });
        std::fs::write(
            root.join("server.properties"),
            format!(
                "server-ip=127.0.0.1\nserver-port={port}\nonline-mode=false\nwhite-list=false\n\
                 level-type=minecraft:flat\ngenerator-settings={flat}\ngenerate-structures=false\nview-distance=2\n\
                 simulation-distance=2\npause-when-empty-seconds=0\n"
            ),
        )?;
        drop(socket);
        let stderr = std::fs::File::create(root.join("stderr.log"))?;
        let mut child = Command::new("java")
            .args(["-Xmx1G", "-jar"])
            .arg(jar)
            .arg("nogui")
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .context("start Java for Sand tests")?;
        let input = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, output) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            port,
            child,
            input,
            output,
            recent: VecDeque::new(),
        })
    }

    fn send(&mut self, line: &str) -> Result<()> {
        writeln!(self.input, "{line}").context("send command to Minecraft test server")?;
        self.input.flush()?;
        Ok(())
    }

    fn wait_for(
        &mut self,
        timeout: Duration,
        phase: &str,
        mut matches: impl FnMut(&str) -> bool,
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while let Ok(line) = self
            .output
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if matches(&line) {
                return Ok(());
            }
            if self.recent.len() == 20 {
                self.recent.pop_front();
            }
            self.recent.push_back(line);
            if Instant::now() >= deadline {
                break;
            }
        }
        for line in &self.recent {
            eprintln!("{line}");
        }
        bail!("Minecraft test server did not complete {phase} within {timeout:?}");
    }

    fn load_origin(&mut self, timeout: Duration) -> Result<()> {
        self.send("execute in minecraft:overworld run forceload add 0 0")?;
        let deadline = Instant::now() + timeout;
        loop {
            let time_left = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !time_left.is_zero(),
                "Minecraft did not load the test chunk"
            );
            self.send(
                "execute in minecraft:overworld if loaded 0 80 0 run say __SAND_TEST_READY__",
            )?;
            self.send("say __SAND_TEST_SETUP_DONE__")?;
            let mut ready = false;
            self.wait_for(time_left, "test world setup", |line| {
                ready |= line.ends_with(" __SAND_TEST_READY__");
                line.ends_with(" __SAND_TEST_SETUP_DONE__")
            })?;
            if ready {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn reload(
        &mut self,
        probes: &ReloadProbes,
        generation: usize,
        frozen: bool,
        timeout: Duration,
    ) -> Result<()> {
        probes.update(generation)?;
        self.send("reload")?;
        self.wait_for(timeout, "datapack reload start", |line| {
            line.contains("Reloading!") || line.contains("Reloading resources")
        })?;
        let mut error = false;
        let mut observe = |line: &str| {
            error |= line.contains("Could not load")
                || line.contains("Failed to load")
                || line.contains("/ERROR]");
        };
        if frozen {
            // The resource manager can reload while frozen. The load tag
            // runs on the first subsequently stepped game tick.
            let expected = format!(" {}", probe_token("resource", generation));
            let deadline = Instant::now() + timeout;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                ensure!(
                    !remaining.is_zero(),
                    "Minecraft did not install the reloaded test resources"
                );
                self.send(&format!("function {}", probes.query_id))?;
                self.send("say __SAND_TEST_RELOAD_QUERY_DONE__")?;
                let mut active = false;
                self.wait_for(remaining, "datapack reload resource query", |line| {
                    observe(line);
                    active |= line.ends_with(&expected);
                    line.ends_with(" __SAND_TEST_RELOAD_QUERY_DONE__")
                })?;
                if active {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        } else {
            let expected = format!(" {}", probe_token("load", generation));
            self.wait_for(timeout, "datapack load hook", |line| {
                observe(line);
                line.ends_with(&expected)
            })?;
        }
        ensure!(
            !error,
            "Minecraft reported a datapack error during test reload"
        );
        Ok(())
    }

    fn game_time(&mut self, timeout: Duration) -> Result<u64> {
        self.send("time query gametime")?;
        let mut time = None;
        self.wait_for(timeout, "game time query", |line| {
            time = line
                .rsplit_once("The game time is ")
                .and_then(|(_, value)| value.split_whitespace().next()?.parse().ok());
            time.is_some()
        })?;
        time.context("Minecraft did not report its game time")
    }

    fn fixture_uuid(&mut self, tag: &str, timeout: Duration) -> Result<String> {
        self.send(&format!(
            "execute in minecraft:overworld as @e[tag={tag}] run data get entity @s UUID"
        ))?;
        self.send("say __SAND_TEST_FIXTURE_UUID_DONE__")?;
        let mut matches = Vec::new();
        self.wait_for(timeout, "fixture entity identity", |line| {
            if let Some(uuid) = fixture_uuid_from_feedback(line) {
                matches.push(uuid);
            }
            line.ends_with(" __SAND_TEST_FIXTURE_UUID_DONE__")
        })?;
        ensure!(
            matches.len() == 1,
            "expected exactly one fixture entity with tag {tag}, found {}",
            matches.len()
        );
        Ok(matches.pop().expect("one fixture entity"))
    }

    fn step(&mut self, ticks: u32, timeout: Duration) -> Result<()> {
        if ticks == 0 {
            return Ok(());
        }
        let start = self.game_time(timeout)?;
        self.send(&format!("tick step {ticks}"))?;
        let target = start + u64::from(ticks);
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            ensure!(
                !remaining.is_zero(),
                "Minecraft did not advance {ticks} test ticks"
            );
            let current = self.game_time(remaining)?;
            ensure!(
                current <= target,
                "Minecraft advanced past the requested test tick"
            );
            if current == target {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn stop(&mut self, timeout: Duration) -> Result<()> {
        self.send("stop")?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait()? {
                ensure!(
                    status.success(),
                    "Minecraft test server stopped with {status}"
                );
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        bail!("Minecraft test server did not stop within {timeout:?}");
    }
}

#[derive(Default)]
struct TestClients {
    children: Vec<TestClient>,
}

struct FixtureConnection<'a> {
    version: &'a str,
    player: String,
    input: bool,
}

struct TestClient {
    name: String,
    child: Child,
    control: Option<PathBuf>,
    sent: u32,
}

impl TestClients {
    fn connect(
        &mut self,
        server: &mut TestServer,
        client: &Path,
        root: &Path,
        options: FixtureConnection<'_>,
        timeout: Duration,
    ) -> Result<()> {
        let FixtureConnection {
            version,
            player,
            input,
        } = options;
        let log_path = root.join(format!("{player}.log"));
        let log = std::fs::File::create(&log_path)?;
        let mut command = Command::new(client);
        let control = if input {
            let control = root.join(format!("{player}-control"));
            std::fs::create_dir(&control)?;
            command.env("SAND_TEST_CONTROL", &control);
            Some(control)
        } else {
            None
        };
        let child = command
            .env("SAND_TEST_HOST", Ipv4Addr::LOCALHOST.to_string())
            .env("SAND_TEST_PORT", server.port.to_string())
            .env("SAND_TEST_PLAYER", &player)
            .env("SAND_TEST_MINECRAFT", version)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .spawn()
            .with_context(|| format!("launch fixture client for {player}"))?;
        let joined = format!("{player} joined the game");
        self.children.push(TestClient {
            name: player,
            child,
            control,
            sent: 0,
        });
        server
            .wait_for(timeout, "fixture player login", |line| {
                line.ends_with(&joined)
            })
            .with_context(|| {
                let summary = std::fs::read_to_string(&log_path).unwrap_or_default();
                let tail = summary.lines().rev().take(10).collect::<Vec<_>>();
                format!(
                    "fixture client output: {}",
                    tail.into_iter().rev().collect::<Vec<_>>().join("\n")
                )
            })
    }

    fn action(
        &mut self,
        server: &mut TestServer,
        input: &TestInput,
        timeout: Duration,
    ) -> Result<()> {
        let client = self
            .children
            .get_mut(usize::from(input.player - 1))
            .context("missing input fixture player")?;
        let control = client
            .control
            .as_ref()
            .context("missing input fixture control directory")?;
        let timeout = timeout.min(Duration::from_secs(25));
        let target = match &input.action {
            TestInputAction::Attack(uuid) => Some(uuid.to_ascii_lowercase()),
            TestInputAction::AttackTagged(tag) => Some(server.fixture_uuid(tag, timeout)?),
            _ => None,
        };
        let read_status = |phase: &str, ready: &dyn Fn(&serde_json::Value) -> bool| -> Result<()> {
            let deadline = Instant::now() + timeout;
            loop {
                match std::fs::read(control.join("status.json")) {
                    Ok(bytes) => {
                        let status: serde_json::Value = serde_json::from_slice(&bytes)?;
                        if let Some(error) = status["error"].as_str() {
                            bail!("{} fixture input failed: {error}", client.name);
                        }
                        if ready(&status) {
                            return Ok(());
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
                ensure!(
                    Instant::now() < deadline,
                    "{} timed out waiting for {phase}",
                    client.name,
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        read_status(
            "fixture readiness, target tracking, and menu availability",
            &|status| {
                status["ready"] == true
                    && target
                        .as_ref()
                        .is_none_or(|uuid| status["entities"][uuid].is_number())
                    && match input.action {
                        TestInputAction::ChooseMenu(index) => status["menu_choices"]
                            .as_array()
                            .is_some_and(|choices| choices.iter().any(|choice| choice == index)),
                        TestInputAction::SwapInventory { .. } => status["inventory_ready"] == true,
                        _ => true,
                    }
            },
        )?;
        client.sent += 1;
        let expires = (SystemTime::now().duration_since(UNIX_EPOCH)? + timeout).as_secs_f64();
        let action = match &input.action {
            TestInputAction::Move(position) => serde_json::json!({
                "id": client.sent, "expires_unix": expires, "action": "move_pos_rot", "position": position,
            }),
            TestInputAction::Attack(_) | TestInputAction::AttackTagged(_) => serde_json::json!({
                "id": client.sent, "expires_unix": expires, "action": "attack", "uuid": target,
            }),
            TestInputAction::SelectHotbar(slot) => serde_json::json!({
                "id": client.sent, "expires_unix": expires, "action": "select_hotbar", "slot": slot,
            }),
            TestInputAction::UseItem { offhand } => serde_json::json!({
                "id": client.sent, "expires_unix": expires, "action": "use_item", "offhand": offhand,
            }),
            TestInputAction::ChooseMenu(index) => serde_json::json!({
                "id": client.sent, "expires_unix": expires, "action": "choose_menu", "index": index,
            }),
            TestInputAction::SwapInventory { slot, hotbar } => serde_json::json!({
                "id": client.sent, "expires_unix": expires, "action": "swap_inventory", "slot": slot, "hotbar": hotbar,
            }),
        };
        let temporary = control.join("command.tmp");
        std::fs::write(&temporary, serde_json::to_vec(&action)?)?;
        std::fs::rename(temporary, control.join("command.json"))?;
        read_status("fixture packet transmission", &|status| {
            status["sent_id"] == client.sent
        })?;
        Ok(())
    }

    fn disconnect(&mut self, server: &mut TestServer, timeout: Duration) -> Result<()> {
        for client in &self.children {
            let player = &client.name;
            server.send(&format!("kick {player}"))?;
            let left = format!("{player} left the game");
            server.wait_for(timeout, "fixture player disconnect", |line| {
                line.ends_with(&left)
            })?;
        }
        Ok(())
    }
}

fn fixture_uuid_from_feedback(line: &str) -> Option<String> {
    let (_, words) = line.rsplit_once(" has the following entity data: [I;")?;
    let uuid: [i32; 4] = words
        .strip_suffix(']')?
        .split(',')
        .map(|word| word.trim().parse::<i32>())
        .collect::<Result<Vec<_>, _>>()
        .ok()?
        .try_into()
        .ok()?;
    let hex = uuid.map(|word| format!("{word:08x}")).concat();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

impl Drop for TestClients {
    fn drop(&mut self) {
        for client in &mut self.children {
            let _ = client.child.kill();
            let _ = client.child.wait();
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
