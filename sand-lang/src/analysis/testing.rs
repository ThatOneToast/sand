//! Test entry points share normal function lowering and typed return slots.
use super::*;

/// A discovered Sand test and its command entry point in a test build.
#[derive(Debug, Clone)]
pub struct TestCase {
    /// Source-qualified test name.
    pub name: String,
    /// Generated server-context wrapper, present in test builds only.
    pub runner: String,
    /// Optional authored setup executed before the assertion function.
    pub setup: Option<String>,
    /// Reload the datapacks after setup and before the assertion function.
    pub reload: bool,
    /// Connected fixture players required for the test.
    pub players: u8,
    /// Optional number of game ticks advanced after setup and any reload.
    pub ticks: Option<u32>,
    /// Ordered fixture client actions sent between deterministic tick steps.
    pub input: Vec<TestInput>,
    /// Declaration file.
    pub file: FileId,
    /// Declaration name span.
    pub span: Span,
}

/// A fixture action delivered to one connected player after a specific tick.
#[derive(Debug, Clone)]
pub struct TestInput {
    /// Ticks elapsed since setup and reload.
    pub tick: u32,
    /// One-based number of the receiving fixture client.
    pub player: u8,
    /// Native player input to transmit.
    pub action: TestInputAction,
}

/// Native gameplay input supported by authored tests.
#[derive(Debug, Clone)]
pub enum TestInputAction {
    /// Grounded movement to X, Y, Z with yaw and pitch.
    Move([f64; 5]),
    /// Melee attack against the currently tracked entity with this UUID.
    Attack(String),
    /// Resolve the unique loaded fixture entity with this tag and attack it.
    AttackTagged(String),
    /// Select a zero-based hotbar slot.
    SelectHotbar(u8),
    /// Use the current item. False selects the main hand and true the off hand.
    UseItem { offhand: bool },
    /// Choose a visible button index from the active Sand menu page.
    ChooseMenu(u8),
    /// Perform the native player-inventory hotbar swap for one slot.
    SwapInventory { slot: u8, hotbar: u8 },
}

#[derive(Clone, Default)]
pub(super) struct TestOptions {
    pub(super) setup: Option<DefId>,
    reload: bool,
    players: u8,
    ticks: Option<u32>,
    input: Vec<TestInput>,
}

impl Cx {
    pub(super) fn declare_test(&mut self, def: DefId, item: &Item, function: &FnItem) {
        let Some(attribute) = item.attr("test") else {
            return;
        };
        let file = self.defs[def.0].file;
        if item.attrs.len() != 1 {
            self.error(
                "test",
                file,
                attribute.span,
                "`#[test]` cannot be combined with other function attributes",
            );
        }
        if !function.params.is_empty()
            || self.methods.contains_key(&def)
            || !function.generics.is_empty()
            || self
                .fn_slots
                .get(&def)
                .and_then(|slots| slots.ret.as_ref())
                .is_none_or(|(_, ty)| *ty != Ty::Bool)
        {
            self.error(
                "test",
                file,
                function.name.span,
                "a test must be a plain function with signature `fn name() -> bool`",
            );
        }
        let mut options = TestOptions::default();
        let mut seen = BTreeSet::new();
        for arg in &attribute.args {
            match (&arg.key, &arg.value) {
                (Some(key), AttrValue::Expr(Expr::Bool(reload, _)))
                    if key.name == "reload" && seen.insert("reload") =>
                {
                    options.reload = *reload;
                }
                (Some(key), AttrValue::Expr(Expr::Path(path)))
                    if key.name == "setup" && seen.insert("setup") =>
                {
                    options.setup = self.expect_path(
                        self.defs[def.0].module,
                        path,
                        &[DefKind::Function],
                        "an authored setup function",
                    );
                }
                (Some(key), AttrValue::Expr(value))
                    if key.name == "players" && seen.insert("players") =>
                {
                    if let Some(count) =
                        self.eval_i32(self.defs[def.0].module, file, value, Some(Ty::Number), None)
                    {
                        if (1..=4).contains(&count) {
                            options.players = count as u8;
                        } else {
                            self.error("test", file, value.span(), "test players must be in 1..=4");
                        }
                    }
                }
                (Some(key), AttrValue::Expr(value))
                    if key.name == "ticks" && seen.insert("ticks") =>
                {
                    if let Some(count) =
                        self.eval_i32(self.defs[def.0].module, file, value, Some(Ty::Number), None)
                    {
                        if let Ok(ticks) = u32::try_from(count) {
                            options.ticks = Some(ticks);
                        } else {
                            self.error(
                                "test",
                                file,
                                value.span(),
                                "test ticks must be nonnegative",
                            );
                        }
                    }
                }
                (Some(key), AttrValue::Expr(Expr::Array(values, span)))
                    if key.name == "input" && seen.insert("input") =>
                {
                    if values.len() > 32 {
                        self.error(
                            "test",
                            file,
                            *span,
                            "a test input timeline supports at most 32 actions",
                        );
                    } else {
                        options.input = values
                            .iter()
                            .filter_map(|value| {
                                self.test_input(self.defs[def.0].module, file, value)
                            })
                            .collect();
                    }
                }
                _ => self.error(
                    "test",
                    file,
                    arg.span,
                    "use unique `setup`, `reload`, `players`, `ticks`, and `input` test options",
                ),
            }
        }
        if options.input.iter().any(|value| {
            value.player > options.players || options.ticks.is_none_or(|ticks| value.tick >= ticks)
        }) {
            self.error(
                "test",
                file,
                attribute.span,
                "input actions need a connected player and a tick before the final test tick",
            );
        }
        options.input.sort_by_key(|value| value.tick);
        self.test_functions.insert(def, options);
    }

    fn test_input(&mut self, module: ModuleId, file: FileId, value: &Expr) -> Option<TestInput> {
        let span = value.span();
        let Expr::Call { path, args, .. } = value else {
            self.error(
                "test",
                file,
                span,
                "expected move_player, attack, select_hotbar, use_item, choose_menu, or swap_inventory in the input timeline",
            );
            return None;
        };
        let mut named = BTreeMap::new();
        for arg in args {
            if let (Some(name), ArgValue::Expr(value)) = (&arg.name, &arg.value)
                && named.insert(name.name.as_str(), value).is_none()
            {
                continue;
            }
            self.error(
                "test",
                file,
                arg.span,
                "input arguments must have distinct names",
            );
            return None;
        }
        let tick = named
            .remove("at")
            .and_then(|value| self.eval_i32(module, file, value, Some(Ty::Number), None))
            .and_then(|value| u32::try_from(value).ok());
        let player = named
            .remove("player")
            .and_then(|value| self.eval_i32(module, file, value, Some(Ty::Number), None))
            .filter(|value| (1..=4).contains(value));
        let (Some(tick), Some(player)) = (tick, player) else {
            self.error(
                "test",
                file,
                span,
                "input needs a nonnegative `at` tick and `player` in 1..=4",
            );
            return None;
        };
        let action = match path.last().name.as_str() {
            "move_player" if path.segments.len() == 1 => {
                let mut values = [0.0; 5];
                for (index, (key, limit)) in [
                    ("x", 30_000_000.0),
                    ("y", 20_000_000.0),
                    ("z", 30_000_000.0),
                    ("yaw", 360.0),
                    ("pitch", 90.0),
                ]
                .into_iter()
                .enumerate()
                {
                    let number = match named.remove(key) {
                        Some(Expr::Float(value, _)) => Some(*value),
                        Some(Expr::Neg(inner, _)) if let Expr::Float(value, _) = inner.as_ref() => {
                            Some(-*value)
                        }
                        Some(value) => self
                            .eval_i32(module, file, value, Some(Ty::Number), None)
                            .map(|value| value as f64),
                        None if index >= 3 => Some(0.0),
                        None => None,
                    };
                    let Some(number) = number.filter(|value| value.abs() <= limit) else {
                        self.error(
                            "test",
                            file,
                            span,
                            format!("move_player needs `{key}` in -{limit}..={limit}"),
                        );
                        return None;
                    };
                    values[index] = number;
                }
                TestInputAction::Move(values)
            }
            "attack" if path.segments.len() == 1 => {
                match (named.remove("target"), named.remove("tag")) {
                    (Some(Expr::Str { value: uuid, .. }), None)
                        if uuid.len() == 36
                            && uuid.bytes().enumerate().all(|(index, byte)| {
                                if matches!(index, 8 | 13 | 18 | 23) {
                                    byte == b'-'
                                } else {
                                    byte.is_ascii_hexdigit()
                                }
                            }) =>
                    {
                        TestInputAction::Attack(uuid.clone())
                    }
                    (None, Some(Expr::Str { value: tag, .. }))
                        if !tag.is_empty()
                            && tag.len() <= 64
                            && tag.bytes().all(|byte| {
                                byte.is_ascii_alphanumeric() || b"_.-+".contains(&byte)
                            }) =>
                    {
                        TestInputAction::AttackTagged(tag.clone())
                    }
                    _ => {
                        self.error(
                            "test",
                            file,
                            span,
                            "attack needs one target UUID or a valid fixture entity tag",
                        );
                        return None;
                    }
                }
            }
            "select_hotbar" if path.segments.len() == 1 => {
                let slot = named
                    .remove("slot")
                    .and_then(|value| self.eval_i32(module, file, value, Some(Ty::Number), None))
                    .filter(|slot| (0..=8).contains(slot));
                let Some(slot) = slot else {
                    self.error("test", file, span, "select_hotbar needs a slot in 0..=8");
                    return None;
                };
                TestInputAction::SelectHotbar(slot as u8)
            }
            "use_item" if path.segments.len() == 1 => {
                let offhand = match named.remove("hand") {
                    None => false,
                    Some(Expr::Path(path))
                        if path.segments.len() == 1 && path.last().name == "mainhand" =>
                    {
                        false
                    }
                    Some(Expr::Path(path))
                        if path.segments.len() == 1 && path.last().name == "offhand" =>
                    {
                        true
                    }
                    Some(_) => {
                        self.error(
                            "test",
                            file,
                            span,
                            "use_item hand must be mainhand or offhand",
                        );
                        return None;
                    }
                };
                TestInputAction::UseItem { offhand }
            }
            "choose_menu" if path.segments.len() == 1 => {
                let index = named
                    .remove("index")
                    .and_then(|value| self.eval_i32(module, file, value, Some(Ty::Number), None))
                    .filter(|index| (0..66).contains(index));
                let Some(index) = index else {
                    self.error("test", file, span, "choose_menu needs an index in 0..=65");
                    return None;
                };
                TestInputAction::ChooseMenu(index as u8)
            }
            "swap_inventory" if path.segments.len() == 1 => {
                let mut argument = |key, range: std::ops::RangeInclusive<i64>| {
                    named
                        .remove(key)
                        .and_then(|value| {
                            self.eval_i32(module, file, value, Some(Ty::Number), None)
                        })
                        .filter(|value| range.contains(value))
                        .map(|value| value as u8)
                };
                let (Some(slot), Some(hotbar)) =
                    (argument("slot", 9..=44), argument("hotbar", 0..=8))
                else {
                    self.error(
                        "test",
                        file,
                        span,
                        "swap_inventory needs a slot in 9..=44 and hotbar in 0..=8",
                    );
                    return None;
                };
                TestInputAction::SwapInventory { slot, hotbar }
            }
            _ => {
                self.error(
                    "test",
                    file,
                    span,
                    "expected move_player, attack, select_hotbar, use_item, choose_menu, or swap_inventory in the input timeline",
                );
                return None;
            }
        };
        if let Some(name) = named.keys().next() {
            self.error(
                "test",
                file,
                span,
                format!("unknown input argument `{name}`"),
            );
            return None;
        }
        Some(TestInput {
            tick,
            player: player as u8,
            action,
        })
    }

    pub(super) fn discover_tests(&mut self, lowerer: &Lowering) {
        for (owner, facts) in &lowerer.facts {
            if self.test_functions.contains_key(owner) {
                continue;
            }
            for (callee, span) in facts.all_calls.iter().chain(&facts.schedules) {
                if self.test_functions.contains_key(callee) {
                    self.error(
                        "test",
                        facts.file,
                        *span,
                        "test functions can only be called by other tests",
                    );
                }
            }
        }
        for (def, options) in self.test_functions.clone() {
            let d = self.defs[def.0].clone();
            if !matches!(
                d.info,
                DefInfo::Function {
                    context: Context::Server,
                    ..
                }
            ) {
                self.error(
                    "test",
                    d.file,
                    d.name_span,
                    "a test must run without a player or entity executor",
                );
            }
            let setup = options.setup.and_then(|setup| {
                let setup_def = &self.defs[setup.0];
                if self.test_functions.contains_key(&setup)
                    || !matches!(
                        &setup_def.info,
                        DefInfo::Function {
                            context: Context::Server,
                            ..
                        }
                    )
                    || !self
                        .fn_slots
                        .get(&setup)
                        .is_some_and(|slots| slots.params.is_empty() && slots.ret.is_none())
                {
                    self.error(
                        "test",
                        d.file,
                        d.name_span,
                        "test setup must be a parameterless server function returning no value",
                    );
                    return None;
                }
                match self.function_reference(setup)? {
                    pc::FunctionReference::Internal { id } => Some(id.to_string()),
                    _ => None,
                }
            });
            let name = format!(
                "{}::{}",
                self.package.module(d.module).display_path(),
                d.name
            );
            let runner = format!("{}:sand.lang_test/{}", self.namespace(), self.tests.len());
            self.tests.insert(
                def,
                TestCase {
                    name,
                    runner,
                    setup,
                    reload: options.reload,
                    players: options.players,
                    ticks: options.ticks,
                    input: options.input,
                    file: d.file,
                    span: d.name_span,
                },
            );
        }
    }

    pub(super) fn test_wrapper(
        &self,
        def: DefId,
        test: &TestCase,
        index: usize,
    ) -> Option<pc::Function> {
        let (returned, Ty::Bool) = self.fn_slots.get(&def)?.ret.as_ref()? else {
            return None;
        };
        let score = pc::FieldReference {
            state: self.locals_state_id().parse().ok()?,
            field: returned.clone(),
        };
        let at = |action| op_at(action, test.file, test.span);
        let mark = |result| {
            at(pc::Action::Raw {
                command: format!("say __SAND_TEST_{index}_{result}__"),
            })
        };
        Some(pc::Function {
            id: test.runner.parse().ok()?,
            context: pc::ExecutionContext::Server,
            body: vec![
                at(pc::Action::ScoreSet {
                    score: score.clone(),
                    value: 0,
                }),
                at(pc::Action::Call {
                    function: self.function_reference(def)?,
                }),
                at(pc::Action::Branch {
                    condition: pc::Condition::Range(pc::ScoreComparison {
                        score,
                        min: Some(1),
                        max: Some(1),
                    }),
                    then: vec![mark("PASS")],
                    otherwise: vec![mark("FAIL")],
                }),
            ],
        })
    }
}
