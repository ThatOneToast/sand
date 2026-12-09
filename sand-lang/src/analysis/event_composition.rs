//! Compile authored event correlations into player-owned State and tick operations.

use super::*;
use sand::events::TickWindow;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Match {
    All,
    Any,
}

#[derive(Clone)]
struct Rule {
    mode: Match,
    parents: Vec<DefId>,
    windows: BTreeMap<DefId, i32>,
    payload: Option<DefId>,
}

#[derive(Clone, Default)]
pub(super) struct Composition {
    rules: BTreeMap<DefId, Rule>,
    native: BTreeMap<DefId, pc::EventHook>,
    order: Vec<DefId>,
    tracked: BTreeMap<DefId, i32>,
    payload_sources: BTreeSet<DefId>,
    payload_parents: BTreeMap<DefId, DefId>,
    payload_alternatives: BTreeSet<DefId>,
}

impl Composition {
    pub(super) fn is_derived(&self, event: DefId) -> bool {
        self.rules.contains_key(&event)
    }

    pub(super) fn needs_player(&self, event: DefId) -> bool {
        self.tracked.contains_key(&event)
            || self.is_derived(event)
            || self.native.contains_key(&event)
    }

    pub(super) fn native(&self, event: DefId) -> Option<&pc::EventHook> {
        self.native.get(&event)
    }

    fn is_source(&self, event: DefId) -> bool {
        self.tracked.contains_key(&event) && !self.is_derived(event)
    }

    fn order(&mut self) {
        let mut remaining = BTreeMap::new();
        let mut children = BTreeMap::<DefId, Vec<DefId>>::new();
        for (&event, rule) in &self.rules {
            let dependencies: BTreeSet<_> = rule
                .parents
                .iter()
                .chain(rule.windows.keys())
                .copied()
                .filter(|parent| self.is_derived(*parent))
                .collect();
            remaining.insert(event, dependencies.len());
            for parent in dependencies {
                children.entry(parent).or_default().push(event);
            }
        }
        let mut ready: BTreeSet<_> = remaining
            .iter()
            .filter_map(|(&event, &count)| (count == 0).then_some(event))
            .collect();
        while let Some(event) = ready.pop_first() {
            self.order.push(event);
            for child in children.remove(&event).into_iter().flatten() {
                let count = remaining.get_mut(&child).expect("known rule");
                *count -= 1;
                if *count == 0 {
                    ready.insert(child);
                }
            }
        }
    }
}

impl Cx {
    pub(super) fn collect_event_composition(&mut self) {
        let mut composition = Composition::default();
        for index in 0..self.package.modules.len() {
            let module = ModuleId(index);
            let file = self.package.module(module).file;
            for item in self.package.module(module).items.clone() {
                let ItemKind::Event(event) = &item.kind else {
                    continue;
                };
                if item.attrs.is_empty() {
                    continue;
                }
                let Some(def) = self.def_by_span(module, event.name.span) else {
                    continue;
                };
                if let Some(attr) = item.attr("source") {
                    if item.attrs.len() != 1 || !event.params.is_empty() {
                        self.error(
                            "event",
                            file,
                            item.span,
                            "a native event source needs one source attribute and no payload",
                        );
                        continue;
                    }
                    if let Some((event, _)) = self.event_attr(module, file, attr)
                        && let Some(when) = self.event_guard(module, file, attr)
                        && let Some(function) = self.function_reference(def)
                    {
                        composition.native.insert(
                            def,
                            pc::EventHook {
                                event,
                                when,
                                function,
                            },
                        );
                    }
                    continue;
                }
                let Some(rule) = self.event_rule(module, file, &item) else {
                    continue;
                };
                if !event.params.is_empty() {
                    let parents = match (rule.payload, rule.mode, rule.parents.as_slice()) {
                        (Some(parent), _, _) => vec![parent],
                        (None, Match::All, [parent]) => vec![*parent],
                        (None, Match::Any, parents) => parents.to_vec(),
                        _ => Vec::new(),
                    };
                    if parents.is_empty() {
                        self.error(
                            "event", file, event.name.span,
                            "a composed event cannot declare a payload with multiple parents unless an `after_all` clause names its source with `#[payload(Event)]`",
                        );
                        continue;
                    }
                    let compatible = parents.iter().all(|parent| {
                        self.fn_slots
                            .get(&def)
                            .zip(self.fn_slots.get(parent))
                            .is_some_and(|(derived, parent)| {
                                derived
                                    .params
                                    .iter()
                                    .map(|param| param.2)
                                    .eq(parent.params.iter().map(|param| param.2))
                                    && derived.writebacks.is_empty()
                                    && parent.writebacks.is_empty()
                            })
                    });
                    if !compatible {
                        self.error(
                            "event",
                            file,
                            event.name.span,
                            "the composed event payload must match its parent types and order",
                        );
                        continue;
                    }
                    composition.payload_sources.extend(&parents);
                    if rule.mode == Match::Any && rule.payload.is_none() {
                        composition.payload_alternatives.insert(def);
                    } else {
                        composition.payload_parents.insert(def, parents[0]);
                    }
                } else if rule.payload.is_some() {
                    self.error(
                        "event",
                        file,
                        event.name.span,
                        "`payload` needs declared event parameters",
                    );
                    continue;
                }
                if composition.rules.len() >= 128 {
                    self.error(
                        "event",
                        file,
                        event.name.span,
                        "a pack supports at most 128 composed events",
                    );
                    continue;
                }
                for &parent in &rule.parents {
                    composition.tracked.entry(parent).or_insert(0);
                }
                for (&parent, &ticks) in &rule.windows {
                    let maximum = composition.tracked.entry(parent).or_insert(0);
                    *maximum = (*maximum).max(ticks);
                }
                composition.rules.insert(def, rule);
            }
        }
        composition.order();
        if composition.order.len() != composition.rules.len() {
            let resolved: BTreeSet<_> = composition.order.iter().copied().collect();
            for event in composition
                .rules
                .keys()
                .filter(|event| !resolved.contains(event))
            {
                let def = &self.defs[event.0];
                self.error(
                    "event",
                    def.file,
                    def.name_span,
                    "composed event depends on an event cycle",
                );
            }
        }
        self.event_composition = composition;
    }

    fn event_parent(&mut self, module: ModuleId, file: FileId, arg: &AttrArg) -> Option<DefId> {
        if arg.key.is_none()
            && let AttrValue::Expr(Expr::Path(path)) = &arg.value
        {
            return self.expect_path(module, path, &[DefKind::Event], "an authored event");
        }
        self.error("event", file, arg.span, "expected an authored event name");
        None
    }

    fn event_rule(&mut self, module: ModuleId, file: FileId, item: &Item) -> Option<Rule> {
        let mut occurrence = None;
        let mut windows = BTreeMap::new();
        let mut payload = None;
        for attr in &item.attrs {
            let mode = match attr.name() {
                "after" | "after_all" => Match::All,
                "after_any" => Match::Any,
                "payload" => {
                    let [arg] = attr.args.as_slice() else {
                        self.error("event", file, attr.span, "use `#[payload(Event)]`");
                        return None;
                    };
                    if payload.is_some() {
                        self.error("event", file, attr.span, "choose one payload source");
                        return None;
                    }
                    payload = Some(self.event_parent(module, file, arg)?);
                    continue;
                }
                "within" => {
                    let [
                        source,
                        AttrArg {
                            key: Some(key),
                            value: AttrValue::Expr(ticks),
                            ..
                        },
                    ] = &attr.args[..]
                    else {
                        self.error(
                            "event",
                            file,
                            attr.span,
                            "use `#[within(Event, ticks = 20)]`",
                        );
                        continue;
                    };
                    if key.name != "ticks" {
                        self.error("event", file, key.span, "expected `ticks`");
                        continue;
                    }
                    let Some(parent) = self.event_parent(module, file, source) else {
                        continue;
                    };
                    let Some(ticks_value) =
                        self.eval_i32(module, file, ticks, Some(Ty::Number), None)
                    else {
                        continue;
                    };
                    if u32::try_from(ticks_value)
                        .ok()
                        .and_then(|ticks| TickWindow::new(ticks).ok())
                        .is_none()
                    {
                        self.error(
                            "event",
                            file,
                            ticks.span(),
                            format!(
                                "an event window needs 1 through {} ticks",
                                TickWindow::MAX_TICKS
                            ),
                        );
                        continue;
                    }
                    if windows.insert(parent, ticks_value as i32).is_some() || windows.len() > 8 {
                        self.error(
                            "event",
                            file,
                            attr.span,
                            "use at most eight distinct event windows",
                        );
                    }
                    continue;
                }
                _ => {
                    self.error("attribute", file, attr.span,
                        "expected an event attribute such as `#[after(Event)]` or `#[within(Event, ticks = 20)]`");
                    continue;
                }
            };
            let range = if attr.name() == "after" { 1..=1 } else { 2..=8 };
            if occurrence.is_some() || !range.contains(&attr.args.len()) {
                self.error("event", file, attr.span,
                    "use one occurrence clause with one parent for after, or two through eight parents for after_any and after_all");
                continue;
            }
            let parents = attr
                .args
                .iter()
                .map(|arg| self.event_parent(module, file, arg))
                .collect::<Option<Vec<_>>>()?;
            if parents.iter().collect::<BTreeSet<_>>().len() != parents.len() {
                self.error(
                    "event",
                    file,
                    attr.span,
                    "an occurrence clause requires distinct parents",
                );
                continue;
            }
            occurrence = Some((mode, parents));
        }
        let Some((mode, parents)) = occurrence else {
            if !windows.is_empty() || payload.is_some() {
                self.error(
                    "event",
                    file,
                    item.span,
                    "`within` and `payload` need an occurrence clause on the same event",
                );
            }
            return None;
        };
        if payload.is_some_and(|parent| {
            !(windows.contains_key(&parent) || (mode == Match::All && parents.contains(&parent)))
        }) {
            self.error("event", file, item.span, "a payload source must be a required current-cycle parent or have a `within` window");
            return None;
        }
        Some(Rule {
            mode,
            parents,
            windows,
            payload,
        })
    }

    fn event_score(&self, kind: &str, event: DefId) -> pc::FieldReference {
        pc::FieldReference {
            state: format!("{}:sand.event_cycles", self.namespace())
                .parse()
                .expect("valid State identity"),
            field: match &self.defs[event.0].info {
                DefInfo::Function { id, .. } => format!(
                    "{kind}_{}",
                    sand::command::ObjectiveName::logical(id.clone()).as_str(),
                ),
                _ => unreachable!("event dispatcher identity"),
            },
        }
    }

    fn event_parameter_banks(
        &mut self,
        event: DefId,
        bank: &str,
    ) -> Vec<(pc::FieldReference, pc::FieldReference, Ty)> {
        let params = self.fn_slots[&event].params.clone();
        let base = self.event_score(bank, event);
        params
            .into_iter()
            .enumerate()
            .map(|(index, (slot, _, ty))| {
                (
                    self.slot(slot),
                    super::values::child(&base, &format!("p{index}")),
                    ty,
                )
            })
            .collect()
    }

    pub(super) fn record_event_occurrence(
        &mut self,
        def: DefId,
        span: Span,
        body: &mut Vec<pc::Operation>,
    ) {
        let is_source = self.event_composition.is_source(def);
        if self.event_composition.payload_sources.contains(&def) {
            let bank = if is_source {
                "payload_pending"
            } else {
                "payload_current"
            };
            for (param, target, ty) in self.event_parameter_banks(def, bank) {
                self.copy_value(&target, &param, ty, self.defs[def.0].file, span, body);
            }
        }
        if is_source {
            body.push(op_at(
                pc::Action::ScoreSet {
                    score: self.event_score("pending", def),
                    value: 1,
                },
                self.defs[def.0].file,
                span,
            ));
        }
    }

    pub(super) fn append_event_cycle(&mut self, root: &mut pc::Module) {
        // Keep composition available to copy_value while building the cycle.
        let composition = self.event_composition.clone();
        if composition.order.is_empty() {
            return;
        }
        let anchor = self.defs[composition.order[0].0].clone();
        let mut capture = Vec::new();
        let mut expire = Vec::new();
        let mut fields = Vec::new();
        let mut data_fields = Vec::new();
        for (&event, &maximum) in &composition.tracked {
            let (file, span) = (self.defs[event.0].file, self.defs[event.0].name_span);
            let op = |action| op_at(action, file, span);
            let current = self.event_score("current", event);
            fields.push(cycle_field(&current));
            if composition.is_source(event) {
                let pending = self.event_score("pending", event);
                fields.push(cycle_field(&pending));
                capture.extend([
                    op(pc::Action::ScoreOperation {
                        score: current.clone(),
                        operator: pc::ScoreOperator::Set,
                        operand: pc::ScoreOperand::Field(pending.clone()),
                    }),
                    op(pc::Action::ScoreSet {
                        score: pending,
                        value: 0,
                    }),
                ]);
            } else {
                capture.push(op(pc::Action::ScoreSet {
                    score: current.clone(),
                    value: 0,
                }));
            }
            if composition.payload_sources.contains(&event) {
                // Keep the latest payload when a cycle has no new occurrence.
                // A `within` guard controls how long consumers may read it.
                let current_bank = self.event_parameter_banks(event, "payload_current");
                for (_, reference, ty) in &current_bank {
                    self.register_event_payload(reference, *ty, &mut fields, &mut data_fields);
                }
                if composition.is_source(event) {
                    let mut snapshot = Vec::new();
                    let pending_bank = self.event_parameter_banks(event, "payload_pending");
                    for ((_, target, ty), (_, pending, _)) in
                        current_bank.into_iter().zip(pending_bank)
                    {
                        self.register_event_payload(&pending, ty, &mut fields, &mut data_fields);
                        self.copy_value(&target, &pending, ty, file, span, &mut snapshot);
                    }
                    capture.push(op(cycle_branch(current.clone(), 1, snapshot, Vec::new())));
                }
            }
            if maximum > 0 {
                let age = self.event_score("window", event);
                fields.push(cycle_field(&age));
                if composition.is_source(event) {
                    capture.push(op(cycle_branch(
                        current,
                        1,
                        vec![op(pc::Action::ScoreSet {
                            score: age.clone(),
                            value: maximum,
                        })],
                        Vec::new(),
                    )));
                }
                expire.push(op(cycle_branch(
                    age.clone(),
                    1,
                    vec![op(pc::Action::ScoreAdd {
                        score: age,
                        value: -1,
                    })],
                    Vec::new(),
                )));
            }
        }
        root.states.push(pc::State {
            id: self.event_score("current", composition.order[0]).state,
            scope: "player".into(),
            revision: 1,
            migrations: Vec::new(),
            fields,
            data_fields,
        });

        let mut dispatch = Vec::new();
        for &event in &composition.order {
            let rule = &composition.rules[&event];
            let (file, span) = (self.defs[event.0].file, self.defs[event.0].name_span);
            let op = |action| op_at(action, file, span);
            let mut matched = Vec::new();
            if let Some(&maximum) = composition.tracked.get(&event) {
                matched.push(op(pc::Action::ScoreSet {
                    score: self.event_score("current", event),
                    value: 1,
                }));
                if maximum > 0 {
                    matched.push(op(pc::Action::ScoreSet {
                        score: self.event_score("window", event),
                        value: maximum,
                    }));
                }
            }
            if let Some(&parent) = composition.payload_parents.get(&event) {
                matched.extend(self.forward_event_payload(event, parent, file, span));
            }
            if let Some(function) = self.function_reference(event) {
                matched.push(op(pc::Action::Call { function }));
            }
            let mut body = match rule.mode {
                Match::All => rule.parents.iter().rev().fold(matched, |body, &parent| {
                    vec![op(cycle_branch(
                        self.event_score("current", parent),
                        1,
                        body,
                        Vec::new(),
                    ))]
                }),
                Match::Any => rule
                    .parents
                    .iter()
                    .rev()
                    .fold(Vec::new(), |otherwise, &parent| {
                        let mut branch = if composition.payload_alternatives.contains(&event) {
                            self.forward_event_payload(event, parent, file, span)
                        } else {
                            Vec::new()
                        };
                        branch.extend(matched.clone());
                        vec![op(cycle_branch(
                            self.event_score("current", parent),
                            1,
                            branch,
                            otherwise,
                        ))]
                    }),
            };
            for (&parent, &ticks) in rule.windows.iter().rev() {
                let minimum = composition.tracked[&parent] - ticks + 1;
                body = vec![op(cycle_branch(
                    self.event_score("window", parent),
                    minimum,
                    body,
                    Vec::new(),
                ))];
            }
            dispatch.extend(body);
        }
        // Snapshot every player first. Events emitted by any handler during
        // dispatch are recorded in pending scores for the next cycle.
        dispatch.extend(expire);
        for body in [capture, dispatch] {
            if !body.is_empty() {
                root.tick.push(op_at(
                    pc::Action::Players { body },
                    anchor.file,
                    anchor.name_span,
                ));
            }
        }
    }

    fn forward_event_payload(
        &mut self,
        event: DefId,
        parent: DefId,
        file: FileId,
        span: Span,
    ) -> Vec<pc::Operation> {
        let mut operations = Vec::new();
        let parent_bank = self.event_parameter_banks(parent, "payload_current");
        let targets = self.fn_slots[&event].params.clone();
        for ((slot, _, ty), (_, source, _)) in targets.into_iter().zip(parent_bank) {
            let target = self.slot(slot);
            self.copy_value(&target, &source, ty, file, span, &mut operations);
        }
        operations
    }
    fn register_event_payload(
        &mut self,
        reference: &pc::FieldReference,
        ty: Ty,
        fields: &mut Vec<pc::ScoreField>,
        data_fields: &mut Vec<pc::DataField>,
    ) {
        use sand::command::NbtValue;
        for (field, ty) in self.value_slots(reference, ty) {
            let default = match ty {
                Ty::String => Some(NbtValue::String(String::new())),
                Ty::List(_) => Some(NbtValue::List(Vec::new())),
                Ty::Callable(_) => Some(Self::empty_callable()),
                _ => None,
            };
            if let Some(default) = default {
                data_fields.push(pc::DataField {
                    name: Self::data_reference(&field).field.field,
                    default,
                });
            } else {
                fields.push(cycle_field(&field));
            }
        }
    }
}

fn cycle_field(reference: &pc::FieldReference) -> pc::ScoreField {
    pc::ScoreField {
        name: reference.field.clone(),
        default: 0,
        bounds: None,
        timer: false,
    }
}

fn cycle_branch(
    score: pc::FieldReference,
    min: i32,
    then: Vec<pc::Operation>,
    otherwise: Vec<pc::Operation>,
) -> pc::Action {
    pc::Action::Branch {
        condition: pc::Condition::Range(pc::ScoreComparison {
            score,
            min: Some(min),
            max: None,
        }),
        then,
        otherwise,
    }
}
