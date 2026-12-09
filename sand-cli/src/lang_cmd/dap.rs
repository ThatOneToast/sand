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
const ENTITY_SNAPSHOT_LIMIT: usize = 16;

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
    #[serde(default)]
    break_files: Vec<PathBuf>,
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
    owner: Option<sand_lang::DefId>,
    path: PathBuf,
    line: u32,
    column: u32,
    arm: String,
    arm_step: String,
    release: String,
    probes: Vec<String>,
    frames: Vec<FrameProbe>,
}

struct FrameProbe {
    pending: String,
    query: String,
    variables: Vec<LocalProbe>,
    invocation: Option<usize>,
    lineage: Option<usize>,
    callers: Vec<Caller>,
}

#[derive(Clone)]
struct Caller {
    owner: Option<sand_lang::DefId>,
    name: String,
    path: PathBuf,
    line: u32,
    column: u32,
}

struct Invocation {
    id: u32,
    site: usize,
    callers: Vec<Caller>,
    variables: Vec<Value>,
    release: String,
    lineage: u32,
    seed_lineage: Option<String>,
}

struct LocalProbe {
    name: String,
    field: usize,
    ty: sand_lang::Ty,
}

#[derive(Clone, Copy)]
enum StepMode {
    Idle,
    Any,
    Within(sand_lang::DefId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArmMode {
    Breakpoint,
    Step,
}

impl StepMode {
    fn includes(self, site: &Site) -> bool {
        match self {
            Self::Idle => false,
            Self::Any => true,
            Self::Within(owner) => site.owner == Some(owner),
        }
    }
}

struct Session {
    console: ConsoleSession,
    sites: Vec<Site>,
    initial: BTreeSet<usize>,
    armed: BTreeMap<usize, ArmMode>,
    selected: BTreeSet<usize>,
    releasing: BTreeSet<usize>,
    frames: Vec<Invocation>,
    dimensions: Vec<String>,
    stepping: BTreeMap<u32, StepMode>,
    pause_pending: bool,
    snapshot_limit_hit: bool,
}

impl Session {
    fn attach(options: Attach) -> Result<Self> {
        ensure!(options.rcon_port != 0, "rconPort must be positive");
        let input = DebugInput {
            input: Input {
                path: options.package,
            },
            files: options.break_files,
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
                    invocation: probe
                        .frame_fields
                        .iter()
                        .position(|field| field.field.ends_with("_debug_invocation")),
                    lineage: probe
                        .frame_fields
                        .iter()
                        .position(|field| field.field == "__debug_lineage"),
                    callers: probe
                        .origin
                        .as_ref()
                        .and_then(|origin| origin["debug_callers"].as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|origin| caller(&analysis, origin))
                        .collect(),
                });
            }
            ensure!(
                !pending.is_empty(),
                "breakpoint `{label}` has no compiled wait"
            );
            let owner = source_owner(&analysis, *file, span.start);
            let arm = breakpoint_control(&analysis, label, true)?;
            let arm_step = format!(
                "{} 2",
                arm.strip_suffix(" 1")
                    .context("unexpected breakpoint command")?
            );
            sites.push(Site {
                label: label.clone(),
                owner,
                path: source.path.clone(),
                line: position.line + 1,
                column: position.col + 1,
                arm,
                arm_step,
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
        let armed = sites
            .iter()
            .enumerate()
            .filter_map(|(id, site)| {
                let mode = match existing[&site.label] {
                    "armed" => ArmMode::Breakpoint,
                    "stepping" => ArmMode::Step,
                    _ => return None,
                };
                Some((id, mode))
            })
            .collect();
        Ok(Self {
            console: local_console(options.rcon_port)?,
            sites,
            armed,
            initial,
            selected: BTreeSet::new(),
            releasing: BTreeSet::new(),
            frames: Vec::new(),
            dimensions,
            stepping: BTreeMap::new(),
            pause_pending: false,
            snapshot_limit_hit: false,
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
        let desired = self
            .sites
            .iter()
            .enumerate()
            .filter_map(|(id, site)| {
                let explicitly_armed =
                    self.pause_pending || self.initial.contains(&id) || self.selected.contains(&id);
                let mode = if self.releasing.contains(&id) {
                    return None;
                } else if explicitly_armed {
                    ArmMode::Breakpoint
                } else if self.frames.iter().any(|frame| frame.site == id)
                    || self.stepping.values().any(|step| step.includes(site))
                {
                    ArmMode::Step
                } else {
                    return None;
                };
                Some((id, mode))
            })
            .collect();
        self.apply(desired)
    }

    fn apply(&mut self, desired: BTreeMap<usize, ArmMode>) -> Result<()> {
        for (id, site) in self.sites.iter().enumerate() {
            let mode = desired.get(&id).copied();
            if mode == self.armed.get(&id).copied() {
                continue;
            }
            let command = match mode {
                Some(ArmMode::Breakpoint) => &site.arm,
                Some(ArmMode::Step) => &site.arm_step,
                None => &site.release,
            };
            apply_breakpoint_control(&mut self.console, &site.label, command)?;
            if let Some(mode) = mode {
                self.armed.insert(id, mode);
            } else {
                self.armed.remove(&id);
            }
        }
        Ok(())
    }

    fn pending(&mut self, id: usize) -> Result<bool> {
        for probe in &self.sites[id].probes {
            if breakpoint_probe(&mut self.console, probe)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn poll(&mut self) -> Result<Vec<Value>> {
        for id in self.releasing.clone() {
            if !self.pending(id)? {
                self.releasing.remove(&id);
            }
        }
        self.sync()?;
        let mut stops = Vec::new();
        let mut update_sites = false;
        let armed = self.armed.keys().copied().collect::<Vec<_>>();
        for id in armed {
            if !self.pending(id)? {
                continue;
            }
            let breakpoint = self.selected.contains(&id) || self.initial.contains(&id);
            for snapshot in self.snapshot_frames(id)? {
                if self.frames.iter().any(|frame| frame.id == snapshot.id) {
                    continue;
                }
                let step = self
                    .stepping
                    .get(&snapshot.lineage)
                    .is_some_and(|mode| mode.includes(&self.sites[id]));
                if !(breakpoint || step || self.pause_pending) {
                    release_frame(&mut self.console, &snapshot.release)?;
                    continue;
                }
                update_sites |= self.stepping.remove(&snapshot.lineage).is_some();
                update_sites |= std::mem::take(&mut self.pause_pending);
                stops.push(json!({
                    "reason": if step && !breakpoint { "step" } else { "breakpoint" },
                    "threadId": snapshot.id, "allThreadsStopped": false,
                    "hitBreakpointIds": [id + 1],
                }));
                self.frames.push(snapshot);
            }
        }
        if update_sites {
            self.sync()?;
        }
        Ok(stops)
    }

    fn resume(&mut self) -> Result<()> {
        self.releasing
            .extend(self.frames.iter().map(|frame| frame.site));
        self.frames.clear();
        self.stepping.clear();
        self.pause_pending = false;
        self.sync()
    }

    fn snapshot_frames(&mut self, id: usize) -> Result<Vec<Invocation>> {
        let mut snapshots = Vec::new();
        for frame in &self.sites[id].frames {
            if !breakpoint_probe(&mut self.console, &frame.pending)? {
                continue;
            }
            if let Some((selector, path)) = frame
                .query
                .strip_prefix("data get entity ")
                .and_then(|query| query.split_once(' '))
                && let Some(selector) = selector.strip_suffix(",limit=1]")
            {
                for dimension in &self.dimensions {
                    let response = self.console.query(&format!(
                        "execute in {dimension} as {selector},distance=0..,limit={ENTITY_SNAPSHOT_LIMIT}] run data get entity @s {path}"
                    ))?;
                    let mut remainder = response.as_str();
                    let mut count = 0;
                    // RCON concatenates feedback from the selected entities.
                    while let Some((_, value)) = data_contents(remainder) {
                        let Some((fields, rest)) = snbt_entries(value, '{', '}') else {
                            break;
                        };
                        count += 1;
                        if let Some(invocation) = frame.invocation(&fields) {
                            let (key, serial) = invocation;
                            let target = format!(
                                "execute in {dimension} as {selector},distance=0..,nbt={{data:{{sand_wait:{{{key}:{serial}}}}}}}] run data modify entity @s {path}"
                            );
                            snapshots.push(frame.snapshot(id, &fields, &target, &key, serial));
                        }
                        remainder = rest;
                    }
                    self.snapshot_limit_hit |= count == ENTITY_SNAPSHOT_LIMIT;
                }
            } else if let Some(queue) = frame.query.strip_suffix("[0].frame") {
                let response = self.console.query(queue)?;
                if let Some(storage) = queue.strip_prefix("data get storage ")
                    && let Some((_, value)) = data_contents(&response)
                    && let Some((entries, _)) = snbt_entries(value, '[', ']')
                {
                    for entry in entries {
                        if let Some((fields, _)) = snbt_entries(entry, '{', '}')
                            && let Some(value) = fields
                                .iter()
                                .find_map(|field| field.strip_prefix("frame:").map(str::trim))
                            && let Some((fields, _)) = snbt_entries(value, '{', '}')
                            && let Some((key, serial)) = frame.invocation(&fields)
                        {
                            let target = format!(
                                "data modify storage {storage}[{{frame:{{{key}:{serial}}}}}].frame"
                            );
                            snapshots.push(frame.snapshot(id, &fields, &target, &key, serial));
                        }
                    }
                }
            }
        }
        snapshots.sort_by_key(|frame| frame.id);
        snapshots.dedup_by_key(|frame| frame.id);
        Ok(snapshots)
    }

    fn scopes(&self, frame_id: Option<u64>) -> Value {
        let scopes = self
            .frames
            .iter()
            .filter(|frame| {
                frame_id.is_none_or(|id| id == u64::from(THREAD) || id == u64::from(frame.id))
            })
            .map(|frame| {
                let name = if self.frames.len() == 1 {
                    "Locals".to_owned()
                } else {
                    format!("Invocation {} locals", frame.id - 1)
                };
                json!({ "name": name, "presentationHint": "locals",
                "variablesReference": frame.id, "expensive": false })
            })
            .collect::<Vec<_>>();
        json!({ "scopes": scopes })
    }

    fn variables(&self, reference: &Value) -> Result<Value> {
        let id = reference.as_u64().context("unknown variable scope")?;
        let variables = self
            .frames
            .iter()
            .find(|frame| u64::from(frame.id) == id)
            .context("unknown variable scope")?;
        Ok(json!({ "variables": variables.variables }))
    }

    fn threads(&self) -> Value {
        let mut threads = vec![json!({ "id": THREAD, "name": "Sand datapack" })];
        threads.extend(self.frames.iter().map(|frame| {
            json!({
                "id": frame.id, "name": format!("Invocation {}", frame.id - 1)
            })
        }));
        json!({ "threads": threads })
    }

    fn continue_invocation(&mut self, thread: u64, stepping: StepMode) -> Result<Value> {
        let frame = self
            .frames
            .iter()
            .find(|frame| u64::from(frame.id) == thread)
            .context("unknown stopped invocation")?;
        let id = frame.id;
        let release = frame.release.clone();
        if !matches!(stepping, StepMode::Idle) {
            let seed = frame
                .seed_lineage
                .clone()
                .context("rebuild the pack to enable invocation stepping")?;
            self.stepping.insert(id - 1, stepping);
            if let Err(error) = self.sync().and_then(|()| {
                let response = self.console.query(&seed)?;
                ensure!(
                    response.contains("Modified"),
                    "could not mark the stepping invocation: {response}"
                );
                Ok(())
            }) {
                self.stepping.remove(&(id - 1));
                let _ = self.sync();
                return Err(error);
            }
        }
        if let Err(error) = release_frame(&mut self.console, &release) {
            self.stepping.remove(&(id - 1));
            let _ = self.sync();
            return Err(error);
        }
        self.frames.retain(|frame| frame.id != id);
        self.sync()?;
        Ok(json!({ "allThreadsContinued": false }))
    }

    fn stack_trace(&self, thread: u64) -> Value {
        let frames = self
            .invocation(thread)
            .map(|frame| {
                let site = &self.sites[frame.site];
                let top = json!({ "id": thread, "name": site.label,
                "source": { "name": site.path.file_name().and_then(|name| name.to_str()), "path": site.path },
                    "line": site.line, "column": site.column,
                });
                std::iter::once(top).chain(frame.callers.iter().enumerate().map(|(depth, caller)| {
                json!({ "id": (1_u64 << 32) + thread * 256 + depth as u64, "name": caller.name,
                    "source": { "name": caller.path.file_name().and_then(|name| name.to_str()), "path": caller.path },
                    "line": caller.line, "column": caller.column,
                })
            })).collect::<Vec<_>>()
            })
            .unwrap_or_default();
        json!({ "stackFrames": frames, "totalFrames": frames.len() })
    }

    fn invocation(&self, thread: u64) -> Option<&Invocation> {
        if thread == u64::from(THREAD) {
            return self.frames.first();
        }
        self.frames
            .iter()
            .find(|frame| u64::from(frame.id) == thread)
    }
}

fn breakpoint_probe(console: &mut ConsoleSession, command: &str) -> Result<bool> {
    let response = console.query(command)?;
    // Vanilla can prepend feedback from another command with no separator.
    // The execute condition's result is the final feedback in the response.
    match response.trim_end().rsplit_once("Test ") {
        Some((_, "failed")) => Ok(false),
        Some((_, "passed")) => Ok(true),
        Some((_, result))
            if result
                .strip_prefix("passed. Count: ")
                .is_some_and(|count| count.parse::<u32>().is_ok()) =>
        {
            Ok(true)
        }
        _ => anyhow::bail!("could not inspect breakpoint wait: {response}"),
    }
}

fn release_frame(console: &mut ConsoleSession, command: &str) -> Result<()> {
    let response = console.query(command)?;
    ensure!(
        response.contains("Modified"),
        "could not release invocation: {response}"
    );
    Ok(())
}

fn caller(analysis: &sand_lang::Analysis, origin: &Value) -> Option<Caller> {
    let file = sand_lang::FileId(usize::try_from(origin["file"].as_u64()?).ok()?);
    let start = usize::try_from(origin["start"].as_u64()?).ok()?;
    let source = analysis.package.files.get(file.0)?;
    let position = source.lines.utf16(start);
    let owner = source_owner(analysis, file, start);
    Some(Caller {
        owner,
        name: owner.map_or_else(|| "caller".into(), |owner| analysis.def(owner).name.clone()),
        path: source.path.clone(),
        line: position.line + 1,
        column: position.col + 1,
    })
}

fn source_owner(
    analysis: &sand_lang::Analysis,
    file: sand_lang::FileId,
    start: usize,
) -> Option<sand_lang::DefId> {
    analysis
        .defs
        .iter()
        .enumerate()
        .filter(|(_, def)| {
            def.file == file
                && def.span.contains(start)
                && matches!(def.info, sand_lang::DefInfo::Function { .. })
        })
        .min_by_key(|(_, def)| def.span.end - def.span.start)
        .map(|(id, _)| analysis.origin(sand_lang::DefId(id)))
}

fn data_contents(response: &str) -> Option<(&str, &str)> {
    [
        " has the following contents: ",
        " has the following entity data: ",
    ]
    .into_iter()
    .filter_map(|separator| response.split_once(separator))
    .min_by_key(|(prefix, _)| prefix.len())
}

// Split the generated frame's top-level entries while preserving Minecraft's
// display of nested lists, compounds, and quoted strings as the value text.
fn snbt_entries(value: &str, open: char, close: char) -> Option<(Vec<&str>, &str)> {
    let contents = value.strip_prefix(open)?;
    let mut entries = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    let mut delimiters = vec![close];
    let mut start = 0;
    for (offset, character) in contents.char_indices() {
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
            '{' => delimiters.push('}'),
            '[' => delimiters.push(']'),
            '}' | ']' => {
                if delimiters.pop()? != character {
                    return None;
                }
                if delimiters.is_empty() {
                    let entry = contents[start..offset].trim();
                    if !entry.is_empty() {
                        entries.push(entry);
                    }
                    return Some((entries, &contents[offset + 1..]));
                }
            }
            ',' if delimiters.len() == 1 => {
                entries.push(contents[start..offset].trim());
                start = offset + 1;
            }
            _ => {}
        }
    }
    None
}

impl FrameProbe {
    fn snapshot(
        &self,
        site: usize,
        fields: &[&str],
        target: &str,
        invocation: &str,
        serial: u32,
    ) -> Invocation {
        let id = serial + 1;
        let seed_lineage = self
            .lineage
            .map(|index| format!("{target}.f{index} set value {serial}"));
        let lineage = self
            .lineage
            .and_then(|index| Self::integer_field(fields, &format!("f{index}")))
            .unwrap_or_default();
        Invocation {
            id,
            site,
            callers: self.callers.clone(),
            variables: self.variables(fields),
            release: format!("{target}.{invocation} set value 0"),
            lineage,
            seed_lineage,
        }
    }

    fn invocation(&self, fields: &[&str]) -> Option<(String, u32)> {
        let key = format!("f{}", self.invocation?);
        let serial = Self::integer_field(fields, &key)?;
        (serial != 0 && serial <= i32::MAX as u32).then_some((key, serial))
    }

    fn integer_field(fields: &[&str], key: &str) -> Option<u32> {
        fields.iter().find_map(|entry| {
            let (field, value) = entry.split_once(':')?;
            (field.trim() == key)
                .then(|| value.trim().parse::<u32>().ok())
                .flatten()
        })
    }

    fn variables(&self, entries: &[&str]) -> Vec<Value> {
        let fields: BTreeMap<usize, &str> = entries
            .iter()
            .filter_map(|entry| {
                let (name, value) = entry.split_once(':')?;
                Some((name.strip_prefix('f')?.parse().ok()?, value.trim()))
            })
            .collect();
        self.variables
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
            .collect()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let desired = self
            .initial
            .iter()
            .map(|&id| (id, ArmMode::Breakpoint))
            .collect();
        let _ = self.apply(desired);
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
    let mut warned_snapshot_limit = false;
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
                    "continue" | "next" | "stepIn" | "stepOut" if success => writer.event(
                        "continued",
                        json!({ "threadId": request.arguments["threadId"].as_u64().unwrap_or(u64::from(THREAD)),
                            "allThreadsContinued": request.command == "continue" && request.arguments["threadId"].as_u64().is_none_or(|thread| thread == u64::from(THREAD)) }),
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
                        Ok(stops) => {
                            if session.snapshot_limit_hit && !warned_snapshot_limit {
                                writer.event("output", json!({
                                    "category": "console",
                                    "output": format!("Sand displays up to {ENTITY_SNAPSHOT_LIMIT} entity invocations per breakpoint probe and dimension. Resume visible invocations to inspect more.\n"),
                                }))?;
                                warned_snapshot_limit = true;
                            }
                            for stop in stops {
                                writer.event("stopped", stop)?;
                            }
                        }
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
        return Ok(
            json!({ "supportsConfigurationDoneRequest": true, "supportsSingleThreadExecutionRequests": true }),
        );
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
        "threads" => Ok(session.threads()),
        "stackTrace" => Ok(session.stack_trace(
            request.arguments["threadId"]
                .as_u64()
                .unwrap_or(u64::from(THREAD)),
        )),
        "scopes" => Ok(session.scopes(request.arguments["frameId"].as_u64())),
        "variables" => session.variables(&request.arguments["variablesReference"]),
        "continue" => {
            if let Some(thread) = request.arguments["threadId"].as_u64()
                && thread != u64::from(THREAD)
            {
                return session.continue_invocation(thread, StepMode::Idle);
            }
            session.resume()?;
            Ok(json!({ "allThreadsContinued": true }))
        }
        "next" | "stepIn" | "stepOut" => {
            let thread = request.arguments["threadId"]
                .as_u64()
                .unwrap_or(u64::from(THREAD));
            let frame = session
                .invocation(thread)
                .context("stop at a breakpoint before stepping")?;
            let mode = match request.command.as_str() {
                "next" => session.sites[frame.site]
                    .owner
                    .map_or(StepMode::Any, StepMode::Within),
                "stepOut" => StepMode::Within(
                    frame
                        .callers
                        .first()
                        .and_then(|caller| caller.owner)
                        .context("no retained source caller to step out to")?,
                ),
                _ => StepMode::Any,
            };
            session.continue_invocation(u64::from(frame.id), mode)?;
            Ok(json!({}))
        }
        "pause" => {
            session.pause_pending = true;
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
    use super::*;
    use crate::dev::rcon::test_console;

    #[test]
    fn discovers_and_resumes_a_later_invocation_while_the_first_stays_paused() {
        let mut snapshots = 0;
        let (console, worker) = test_console(move |command| match command {
            "execute if data storage test:wait pending[0]" => {
                "#sand_line_debug_journal_668a6116 has 1 [s76deb2bf1010b45]Test passed. Count: 1"
            }
            "data get storage test:wait pending" => {
                snapshots += 1;
                if snapshots == 2 {
                    "test:wait has the following contents: [{frame:{f0:1}}, {frame:{f0:2}}]"
                } else {
                    "test:wait has the following contents: [{frame:{f0:1}}]"
                }
            }
            "data modify storage test:wait pending[{frame:{f0:2}}].frame.f0 set value 0" => {
                "Modified test:wait"
            }
            _ => panic!("unexpected command: {command}"),
        });
        let pending = "execute if data storage test:wait pending[0]";
        let mut session = Session {
            console,
            sites: vec![Site {
                label: "waiting".into(),
                owner: None,
                path: "pack.sand".into(),
                line: 3,
                column: 1,
                arm: String::new(),
                arm_step: String::new(),
                release: String::new(),
                probes: vec![pending.into()],
                frames: vec![FrameProbe {
                    pending: pending.into(),
                    query: "data get storage test:wait pending[0].frame".into(),
                    variables: Vec::new(),
                    invocation: Some(0),
                    lineage: None,
                    callers: Vec::new(),
                }],
            }],
            initial: BTreeSet::from([0]),
            armed: BTreeMap::from([(0, ArmMode::Breakpoint)]),
            selected: BTreeSet::from([0]),
            releasing: BTreeSet::new(),
            frames: Vec::new(),
            dimensions: Vec::new(),
            stepping: BTreeMap::from([(99, StepMode::Any)]),
            pause_pending: false,
            snapshot_limit_hit: false,
        };
        assert_eq!(session.poll().unwrap()[0]["threadId"], 2);
        assert!(session.stepping.contains_key(&99));
        let stops = session.poll().unwrap();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0]["threadId"], 3);
        assert!(session.stepping.contains_key(&99));
        assert_eq!(session.threads()["threads"].as_array().unwrap().len(), 3);
        assert_eq!(session.stack_trace(3)["stackFrames"][0]["line"], 3);
        assert_eq!(
            session.scopes(Some(3))["scopes"][0]["variablesReference"],
            3
        );
        assert_eq!(
            session.continue_invocation(3, StepMode::Idle).unwrap()["allThreadsContinued"],
            false
        );
        assert!(session.poll().unwrap().is_empty());
        assert_eq!(session.stack_trace(2)["totalFrames"], 1);
        assert_eq!(session.stack_trace(3)["totalFrames"], 0);
        drop(session);
        worker.join().unwrap();
    }

    #[test]
    fn breakpoint_probe_reads_the_final_condition_result() {
        let (mut console, worker) = test_console(|command| match command {
            "failed" => "#journal has 1 [score]Test failed",
            "unexpected" => "Test passed\nUnknown command",
            _ => panic!("unexpected command: {command}"),
        });
        assert!(!breakpoint_probe(&mut console, "failed").unwrap());
        assert!(breakpoint_probe(&mut console, "unexpected").is_err());
        drop(console);
        worker.join().unwrap();
    }

    #[test]
    fn keeps_quoted_separators_and_adjacent_rcon_feedback() {
        let (result, rest) = snbt_entries(
            r#"{f0: 7, f1: "a, \"b\"", f2: [{nested: 'x,y'}], f3: [I; 1, 2]}Marker"#,
            '{',
            '}',
        )
        .unwrap();
        assert_eq!(result[0], "f0: 7");
        assert_eq!(result[1], r#"f1: "a, \"b\"""#);
        assert_eq!(result[2], "f2: [{nested: 'x,y'}]");
        assert_eq!(result[3], "f3: [I; 1, 2]");
        assert_eq!(rest, "Marker");
        assert!(snbt_entries("{f0:[1, 2}", '{', '}').is_none());
    }
}
