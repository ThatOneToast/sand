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
    /// Declaration file.
    pub file: FileId,
    /// Declaration name span.
    pub span: Span,
}

#[derive(Clone, Copy, Default)]
pub(super) struct TestOptions {
    pub(super) setup: Option<DefId>,
    reload: bool,
    players: u8,
    ticks: Option<u32>,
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
                            self.error("test", file, value.span(), "test ticks must be nonnegative");
                        }
                    }
                }
                _ => self.error(
                    "test",
                    file,
                    arg.span,
                    "use unique `setup = function`, `reload = true`, `players = count`, and `ticks = count` options",
                ),
            }
        }
        self.test_functions.insert(def, options);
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
