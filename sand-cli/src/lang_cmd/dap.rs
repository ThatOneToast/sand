//! The Debug Adapter Protocol bridge for pre-instrumented Sand packs.

use super::{
    DebugInput, Input, apply_breakpoint_control, breakpoint_control, compiler_inspection_error,
    live_breakpoints, local_console,
};
use crate::dev::rcon::ConsoleSession;
use anyhow::{Context, Result, bail, ensure};
use sand::advanced::compiler::{Compiler, DimensionDefinition};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

const THREAD: u32 = 1;
const LOCALS: u32 = 1;

#[derive(Deserialize)]
struct Request {
    seq: u64,
    command: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attach {
    package: PathBuf,
    rcon_port: u16,
    #[serde(default)]
    break_at: Vec<String>,
    #[serde(default)]
    break_at_server: Vec<String>,
}

#[derive(Deserialize)]
struct SetBreakpoints {
    source: Source,
    #[serde(default)]
    breakpoints: Vec<SourceBreakpoint>,
}

#[derive(Deserialize)]
struct Source {
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceBreakpoint {
    line: u32,
    condition: Option<String>,
    hit_condition: Option<String>,
    log_message: Option<String>,
}

struct Site {
    label: String,
    path: PathBuf,
    line: u32,
    column: u32,
    arm: String,
    release: String,
    probes: Vec<String>,
    frames: Vec<FrameProbe>,
}

struct FrameProbe {
    pending: String,
    query: String,
    variables: Vec<LocalProbe>,
}

struct LocalProbe {
    name: String,
    field: usize,
    ty: sand_lang::Ty,
}

struct Session {
    console: ConsoleSession,
    sites: Vec<Site>,
    initial: BTreeSet<usize>,
    armed: BTreeSet<usize>,
    selected: BTreeSet<usize>,
    releasing: BTreeSet<usize>,
    stopped: Option<usize>,
    frame: Vec<Value>,
    dimensions: Vec<String>,
    stepping: bool,
}

impl Session {
    fn attach(options: Attach) -> Result<Self> {
        ensure!(options.rcon_port != 0, "rconPort must be positive");
        let input = DebugInput {
            input: Input {
                path: options.package,
            },
            entity: options
                .break_at
                .iter()
                .map(|site| site.parse())
                .collect::<Result<_>>()?,
            server: options
                .break_at_server
                .iter()
                .map(|site| site.parse())
                .collect::<Result<_>>()?,
        };
        let analysis = input.analyze()?;
        super::report(&analysis)?;
        ensure!(
            !analysis.breakpoints.is_empty(),
            "build the pack with source-line breakpoints or declare named breakpoints"
        );
        let program = analysis.program.as_ref().context("no analysed program")?;
        let mut dimensions = vec![
            "minecraft:overworld".to_owned(),
            "minecraft:the_nether".to_owned(),
            "minecraft:the_end".to_owned(),
        ];
        dimensions.extend(
            program
                .modules
                .iter()
                .flat_map(|module| &module.dimensions)
                .map(|dimension| match dimension {
                    DimensionDefinition::Flat(dimension) => dimension.id.to_string(),
                    DimensionDefinition::Noise(dimension) => dimension.id.to_string(),
                }),
        );
        let probes = Compiler::wait_inspection(program).map_err(compiler_inspection_error)?;
        let mut sites = Vec::new();
        for (label, (file, span)) in &analysis.breakpoints {
            let source = &analysis.package.files[file.0];
            let position = source.lines.utf16(span.start);
            let group = format!("breakpoint_{label}");
            let matching = probes
                .iter()
                .filter(|probe| probe.group.as_deref() == Some(&group));
            let mut frames = Vec::new();
            let mut pending = Vec::new();
            let locals: std::collections::BTreeMap<_, _> = analysis
                .local_scopes
                .iter()
                .filter(|(local_file, extent, _)| local_file == file && extent.contains(span.start))
                .filter_map(|(_, _, id)| {
                    let def = analysis.def(*id);
                    let sand_lang::DefInfo::Local { ty, .. } = def.info else {
                        return None;
                    };
                    Some((analysis.local_slot(*id)?, (&def.name, ty)))
                })
                .collect();
            for probe in matching {
                let test = pending_probe(&probe.command)?;
                pending.push(test.clone());
                let Some(query) = &probe.frame_query else {
                    continue;
                };
                let variables = probe
                    .frame_fields
                    .iter()
                    .enumerate()
                    .filter_map(|(index, field)| {
                        let name = field
                            .field
                            .strip_prefix("__sand_data_")
                            .unwrap_or(&field.field);
                        let (name, ty) = locals.get(name)?;
                        Some(LocalProbe {
                            name: name.to_string(),
                            field: index,
                            ty: *ty,
                        })
                    })
                    .collect();
                frames.push(FrameProbe {
                    pending: test,
                    query: query.clone(),
                    variables,
                });
            }
            ensure!(
                !pending.is_empty(),
                "breakpoint `{label}` has no compiled wait"
            );
            sites.push(Site {
                label: label.clone(),
                path: source.path.clone(),
                line: position.line + 1,
                column: position.col + 1,
                arm: breakpoint_control(&analysis, label, true)?,
                release: breakpoint_control(&analysis, label, false)?,
                probes: pending,
                frames,
            });
        }
        sites.sort_by(|left, right| {
            (&left.path, left.line, left.column).cmp(&(&right.path, right.line, right.column))
        });
        let existing = live_breakpoints(&analysis, options.rcon_port)
            .context("load the pack built with the same breakpoint settings before attaching")?;
        let initial: BTreeSet<_> = sites
            .iter()
            .enumerate()
            .filter_map(|(id, site)| (existing[&site.label] == "armed").then_some(id))
            .collect();
        Ok(Self {
            console: local_console(options.rcon_port)?,
            sites,
            armed: initial.clone(),
            initial,
            selected: BTreeSet::new(),
            releasing: BTreeSet::new(),
            stopped: None,
            frame: Vec::new(),
            dimensions,
            stepping: false,
        })
    }

    fn set_breakpoints(&mut self, request: SetBreakpoints) -> Result<Value> {
        let path = request
            .source
            .path
            .canonicalize()
            .unwrap_or(request.source.path);
        self.selected.retain(|&id| self.sites[id].path != path);
        let mut breakpoints = Vec::new();
        for point in request.breakpoints {
            let supported = point.condition.is_none()
                && point.hit_condition.is_none()
                && point.log_message.is_none();
            let site = self
                .sites
                .iter()
                .position(|site| site.path == path && site.line == point.line);
            breakpoints.push(match site {
                Some(id) if supported => {
                    self.selected.insert(id);
                    json!({ "id": id + 1, "verified": true, "line": point.line, "column": self.sites[id].column })
                }
                _ => json!({
                    "verified": false, "line": point.line,
                    "message": if supported {
                        "This line is not instrumented. Rebuild the pack with a breakpoint here."
                    } else {
                        "Conditional breakpoints and logpoints are unavailable."
                    },
                }),
            });
        }
        self.sync()?;
        Ok(json!({ "breakpoints": breakpoints }))
    }

    fn sync(&mut self) -> Result<()> {
        let mut desired = self.initial.clone();
        desired.extend(&self.selected);
        desired.extend(self.stopped);
        if self.stepping {
            desired.extend(0..self.sites.len());
        }
        for id in &self.releasing {
            desired.remove(id);
        }
        self.apply(desired)
    }

    fn apply(&mut self, desired: BTreeSet<usize>) -> Result<()> {
        let arm = desired.difference(&self.armed).copied().collect::<Vec<_>>();
        let release = self.armed.difference(&desired).copied().collect::<Vec<_>>();
        for (ids, armed) in [(arm, true), (release, false)] {
            for id in ids {
                let site = &self.sites[id];
                let command = if armed { &site.arm } else { &site.release };
                apply_breakpoint_control(&mut self.console, &site.label, command)?;
                if armed {
                    self.armed.insert(id);
                } else {
                    self.armed.remove(&id);
                }
            }
        }
        Ok(())
    }

    fn pending(&mut self, id: usize) -> Result<bool> {
        for probe in &self.sites[id].probes {
            let response = self.console.query(probe)?;
            if response.starts_with("Test passed") {
                return Ok(true);
            }
            ensure!(
                response.starts_with("Test failed"),
                "could not inspect breakpoint wait: {response}"
            );
        }
        Ok(false)
    }

    fn poll(&mut self) -> Result<Option<Value>> {
        for id in self.releasing.clone() {
            if !self.pending(id)? {
                self.releasing.remove(&id);
            }
        }
        self.sync()?;
        if self.stopped.is_some() {
            return Ok(None);
        }
        for id in self.armed.clone() {
            if (!self.stepping && !self.selected.contains(&id)) || !self.pending(id)? {
                continue;
            }
            let reason = if self.selected.contains(&id) {
                "breakpoint"
            } else {
                "step"
            };
            self.frame = self.snapshot_frame(id)?;
            self.stopped = Some(id);
            self.stepping = false;
            self.sync()?;
            return Ok(Some(json!({
                "reason": reason, "threadId": THREAD, "allThreadsStopped": false,
                "hitBreakpointIds": [id + 1],
            })));
        }
        Ok(None)
    }

    fn resume(&mut self, stepping: bool) -> Result<()> {
        if let Some(id) = self.stopped.take() {
            self.releasing.insert(id);
        }
        self.frame.clear();
        self.stepping = stepping;
        self.sync()
    }

    fn snapshot_frame(&mut self, id: usize) -> Result<Vec<Value>> {
        for frame in &self.sites[id].frames {
            if frame.variables.is_empty()
                || !self
                    .console
                    .query(&frame.pending)?
                    .starts_with("Test passed")
            {
                continue;
            }
            let mut queries = Vec::new();
            if frame.query.starts_with("data get entity ") {
                queries.extend(
                    self.dimensions
                        .iter()
                        .map(|dimension| format!("execute in {dimension} run {}", frame.query)),
                );
            } else {
                queries.push(frame.query.clone());
            }
            for query in queries {
                let response = self.console.query(&query)?;
                let Some((_, value)) = data_contents(&response) else {
                    continue;
                };
                let Some(fields) = frame_fields(value) else {
                    continue;
                };
                // Read the whole frame in one command. An armed breakpoint can
                // replace its wait marker on the next tick.
                return Ok(frame
                    .variables
                    .iter()
                    .filter_map(|local| {
                        let raw = fields.get(&local.field)?;
                        let value = match local.ty {
                            sand_lang::Ty::Bool if *raw == "0" => "false".into(),
                            sand_lang::Ty::Bool if *raw == "1" => "true".into(),
                            sand_lang::Ty::Float => raw.parse::<i32>().map_or_else(
                                |_| (*raw).to_owned(),
                                |score| (f64::from(score) / 1000.0).to_string(),
                            ),
                            _ => (*raw).to_owned(),
                        };
                        Some(json!({ "name": local.name, "value": value, "variablesReference": 0 }))
                    })
                    .collect());
            }
        }
        Ok(Vec::new())
    }

    fn scopes(&self) -> Value {
        if self.frame.is_empty() {
            json!({ "scopes": [] })
        } else {
            json!({ "scopes": [{ "name": "Locals", "presentationHint": "locals",
                "variablesReference": LOCALS, "expensive": false }] })
        }
    }

    fn variables(&self, reference: &Value) -> Result<Value> {
        ensure!(
            reference.as_u64() == Some(u64::from(LOCALS)),
            "unknown variable scope"
        );
        ensure!(self.stopped.is_some(), "execution is running");
        Ok(json!({ "variables": self.frame }))
    }

    fn stack_trace(&self) -> Value {
        let frames = self
            .stopped
            .map(|id| {
                let site = &self.sites[id];
                json!({ "id": THREAD, "name": site.label,
                    "source": { "name": site.path.file_name(), "path": site.path },
                    "line": site.line, "column": site.column,
                })
            })
            .into_iter()
            .collect::<Vec<_>>();
        json!({ "stackFrames": frames, "totalFrames": frames.len() })
    }
}

fn data_contents(response: &str) -> Option<(&str, &str)> {
    response
        .split_once(" has the following contents: ")
        .or_else(|| response.split_once(" has the following entity data: "))
}

// Split the generated frame's top-level entries while preserving Minecraft's
// display of nested lists, compounds, and quoted strings as the value text.
fn frame_fields(value: &str) -> Option<BTreeMap<usize, &str>> {
    let contents = value.strip_prefix('{')?.strip_suffix('}')?;
    let mut fields = BTreeMap::new();
    let mut quote = None;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut start = 0;
    for (offset, character) in contents
        .char_indices()
        .chain(std::iter::once((contents.len(), ',')))
    {
        if let Some(delimiter) = quote {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == delimiter {
                quote = None;
            }
            continue;
        }
        match character {
            '\'' | '"' => quote = Some(character),
            '{' | '[' => depth += 1,
            '}' | ']' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                if let Some((name, entry)) = contents[start..offset].trim().split_once(':')
                    && let Some(index) = name.strip_prefix('f').and_then(|index| index.parse().ok())
                {
                    fields.insert(index, entry.trim());
                }
                start = offset + 1;
            }
            _ => {}
        }
    }
    (depth == 0 && quote.is_none()).then_some(fields)
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.apply(self.initial.clone());
    }
}

fn pending_probe(command: &str) -> Result<String> {
    let path = command
        .strip_prefix("data get storage ")
        .context("unexpected breakpoint probe")?;
    let suffix = if path.ends_with(" active") {
        "[0]"
    } else {
        ".pending[0]"
    };
    Ok(format!("execute if data storage {path}{suffix}"))
}

pub(super) fn run() -> Result<()> {
    let (send, receive) = mpsc::sync_channel(32);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let message = read_request(&mut input);
            let last = !matches!(message, Ok(Some(_)));
            if send.send(message).is_err() || last {
                break;
            }
        }
    });
    let mut writer = Protocol {
        stream: io::stdout().lock(),
        sequence: 1,
    };
    let mut session: Option<Session> = None;
    let mut attaching = None;
    loop {
        match receive.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(Some(request))) => {
                if request.command == "attach" {
                    let result = (|| {
                        ensure!(session.is_none(), "debugger is already attached");
                        session = Some(Session::attach(serde_json::from_value(
                            request.arguments.clone(),
                        )?)?);
                        Ok(())
                    })();
                    match result {
                        Ok(()) => {
                            attaching = Some(request);
                            writer.event("initialized", json!({}))?;
                        }
                        Err(error) => writer.response(&request, Err(error))?,
                    }
                    continue;
                }
                let result = handle(&request, session.as_mut());
                let success = result.is_ok();
                writer.response(&request, result)?;
                match request.command.as_str() {
                    "configurationDone" if success => {
                        if let Some(attach) = attaching.take() {
                            writer.response(&attach, Ok(json!({})))?;
                        }
                    }
                    "continue" | "next" if success => writer.event(
                        "continued",
                        json!({ "threadId": THREAD, "allThreadsContinued": true }),
                    )?,
                    "disconnect" => {
                        drop(session.take());
                        writer.event("terminated", json!({}))?;
                        break;
                    }
                    _ => {}
                }
            }
            Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Err(error)) => return Err(error),
            Err(RecvTimeoutError::Timeout) if attaching.is_none() => {
                if let Some(session) = session.as_mut() {
                    match session.poll() {
                        Ok(Some(stop)) => writer.event("stopped", stop)?,
                        Ok(None) => {}
                        Err(error) => {
                            writer.event(
                                "output",
                                json!({ "category": "stderr", "output": format!("{error:#}\n") }),
                            )?;
                            writer.event("terminated", json!({}))?;
                            break;
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    Ok(())
}

fn handle(request: &Request, session: Option<&mut Session>) -> Result<Value> {
    if request.command == "initialize" {
        ensure!(
            request.arguments["linesStartAt1"] != false
                && request.arguments["columnsStartAt1"] != false,
            "the Sand debugger uses one-based source locations"
        );
        return Ok(json!({ "supportsConfigurationDoneRequest": true }));
    }
    if request.command == "disconnect" {
        return Ok(json!({}));
    }
    let session = session.context("attach to a running Sand server first")?;
    match request.command.as_str() {
        "setBreakpoints" => {
            session.set_breakpoints(serde_json::from_value(request.arguments.clone())?)
        }
        "configurationDone" => Ok(json!({})),
        "threads" => Ok(json!({ "threads": [{ "id": THREAD, "name": "Sand datapack" }] })),
        "stackTrace" => Ok(session.stack_trace()),
        "scopes" => Ok(session.scopes()),
        "variables" => session.variables(&request.arguments["variablesReference"]),
        "continue" => {
            session.resume(false)?;
            Ok(json!({ "allThreadsContinued": true }))
        }
        "next" => {
            ensure!(
                session.stopped.is_some(),
                "stop at a breakpoint before stepping"
            );
            session.resume(true)?;
            Ok(json!({}))
        }
        "pause" => {
            session.stepping = true;
            session.sync()?;
            Ok(json!({}))
        }
        command => bail!("unsupported debug request `{command}`"),
    }
}

fn read_request(input: &mut impl BufRead) -> Result<Option<Request>> {
    let mut header = String::new();
    if input.read_line(&mut header)? == 0 {
        return Ok(None);
    }
    let length: usize = header
        .trim_end()
        .strip_prefix("Content-Length:")
        .context("the debug message needs a Content-Length header")?
        .trim()
        .parse()?;
    ensure!(
        (1..=1024 * 1024).contains(&length),
        "invalid debug message size"
    );
    header.clear();
    ensure!(
        input.read_line(&mut header)? > 0 && header.trim().is_empty(),
        "invalid debug message headers"
    );
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)?))
}

struct Protocol<W> {
    stream: W,
    sequence: u64,
}

impl<W: Write> Protocol<W> {
    fn send(&mut self, mut message: Value) -> Result<()> {
        message["seq"] = json!(self.sequence);
        self.sequence += 1;
        let data = serde_json::to_vec(&message)?;
        write!(self.stream, "Content-Length: {}\r\n\r\n", data.len())?;
        self.stream.write_all(&data)?;
        self.stream.flush()?;
        Ok(())
    }

    fn response(&mut self, request: &Request, result: Result<Value>) -> Result<()> {
        let mut message = json!({
            "type": "response", "request_seq": request.seq, "command": request.command,
            "success": result.is_ok(),
        });
        match result {
            Ok(body) => message["body"] = body,
            Err(error) => message["message"] = json!(format!("{error:#}")),
        }
        self.send(message)
    }

    fn event(&mut self, event: &str, body: Value) -> Result<()> {
        self.send(json!({ "type": "event", "event": event, "body": body }))
    }
}

#[cfg(test)]
mod frame_tests {
    use super::frame_fields;

    #[test]
    fn keeps_nested_values_and_quoted_separators_in_the_same_frame() {
        let result =
            frame_fields(r#"{f0: 7, f1: "a, \"b\"", f2: [{nested: 'x,y'}], f3: [I; 1, 2]}"#)
                .unwrap();
        assert_eq!(result[&0], "7");
        assert_eq!(result[&1], r#""a, \"b\"""#);
        assert_eq!(result[&2], "[{nested: 'x,y'}]");
        assert_eq!(result[&3], "[I; 1, 2]");
        assert!(frame_fields("{f0:[1, 2}").is_none());
    }
}
