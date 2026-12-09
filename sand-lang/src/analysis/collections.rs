//! Homogeneous collections reuse the canonical aggregate leaf/call model.
use super::*;

impl Cx {
    pub(super) fn array_type(&mut self, module: ModuleId, element: Ty, length: usize) -> Ty {
        if length > 1024 {
            self.error(
                "type",
                self.package.module(module).file,
                Span::default(),
                "arrays support at most 1024 elements",
            );
            return Ty::Unknown;
        }
        if let Some(def) = self.array_types.get(&(element, length)) {
            return Ty::Struct(*def);
        }
        let file = self.package.module(module).file;
        let def = self.push_def(Def {
            kind: DefKind::Struct,
            name: format!("[{}; {length}]", self.ty_name(element)),
            module,
            file,
            name_span: Span::default(),
            span: Span::default(),
            docs: Vec::new(),
            is_pub: false,
            parent: Some(DefId(self.defs.len())),
            info: DefInfo::Array {
                element,
                fields: Vec::new(),
            },
        });
        let mut fields = Vec::with_capacity(length);
        for index in 0..length {
            fields.push(self.push_def(Def {
                kind: DefKind::Field,
                name: format!("i{index}"),
                module,
                file,
                name_span: Span::default(),
                span: Span::default(),
                docs: Vec::new(),
                is_pub: false,
                parent: Some(def),
                info: DefInfo::Field {
                    ty: element,
                    default: None,
                    bounds: None,
                    timer: false,
                },
            }));
        }
        self.defs[def.0].info = DefInfo::Array { element, fields };
        if self.layout_leaves(Ty::Struct(def)).is_none() {
            self.error(
                "type",
                file,
                Span::default(),
                "array layouts must be finite, at most 32 levels deep and 1024 scalar leaves",
            );
            self.defs[def.0].info = DefInfo::Array {
                element,
                fields: Vec::new(),
            };
            return Ty::Unknown;
        }
        self.array_types.insert((element, length), def);
        Ty::Struct(def)
    }

    pub(super) fn array_shape(&self, ty: Ty) -> Option<(Ty, usize)> {
        let Ty::Struct(def) = ty else {
            return None;
        };
        match &self.defs[def.0].info {
            DefInfo::Array { element, fields } => Some((*element, fields.len())),
            _ => None,
        }
    }
}

impl Cx {
    pub(super) fn emit_array(
        &mut self,
        body: &mut BodyCx,
        dest: &pc::FieldReference,
        ty: Ty,
        expr: &Expr,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<()> {
        if let Expr::ArrayRepeat {
            value,
            length: count,
            span,
        } = expr
        {
            let (element, length) = self.array_shape(ty)?;
            let count = self.eval_i32(body.module, body.file, count, Some(Ty::Number), None)?;
            if count != length as i64 {
                self.error(
                    "type",
                    body.file,
                    *span,
                    format!("expected {length} array elements, found {count}"),
                );
                return None;
            }
            let depth = body.temp_depth;
            let repeated = self.temp(body);
            self.emit(body, &repeated, element, value, ops)?;
            self.value_slots(dest, ty);
            for index in 0..length {
                self.copy_value(
                    &super::values::child(dest, &format!("i{index}")),
                    &repeated,
                    element,
                    body.file,
                    *span,
                    ops,
                );
            }
            body.temp_depth = depth;
            return Some(());
        }
        let Expr::Array(values, location) = expr else {
            unreachable!()
        };
        let span = *location;
        let Some((element, length)) = self.array_shape(ty) else {
            self.error(
                "type",
                body.file,
                span,
                "an array literal needs an array type",
            );
            return None;
        };
        if values.len() != length {
            self.error(
                "type",
                body.file,
                span,
                format!("expected {length} array elements, found {}", values.len()),
            );
            return None;
        }
        self.value_slots(dest, ty);
        for (index, value) in values.iter().enumerate() {
            let field = super::values::child(dest, &format!("i{index}"));
            self.emit(body, &field, element, value, ops)?;
        }
        Some(())
    }

    pub(super) fn emit_index(
        &mut self,
        body: &mut BodyCx,
        dest: &pc::FieldReference,
        ty: Ty,
        expr: &Expr,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<()> {
        let Expr::Index(value, index, span) = expr else {
            unreachable!()
        };
        let array_ty = self.type_of(body, value);
        if self.list_element(array_ty).is_some() {
            return self.emit_list_index(body, dest, ty, expr, ops);
        }
        let Some((element, length)) = self.array_shape(array_ty) else {
            self.error(
                "type",
                body.file,
                value.span(),
                "indexing needs an array value",
            );
            return None;
        };
        if !self.types_agree(body.file, *span, ty, element) {
            return None;
        }
        let depth = body.temp_depth;
        let array = self.temp(body);
        self.emit(body, &array, array_ty, value, ops)?;
        if Self::is_const_in(body, index) {
            let offset = self.eval_i32(body.module, body.file, index, Some(Ty::Number), None)?;
            if offset < 0 || offset as usize >= length {
                self.error(
                    "index",
                    body.file,
                    index.span(),
                    format!("index {offset} is outside an array of length {length}"),
                );
                body.temp_depth = depth;
                return None;
            }
            self.copy_value(
                dest,
                &super::values::child(&array, &format!("i{offset}")),
                element,
                body.file,
                *span,
                ops,
            );
        } else {
            let selected = self.temp(body);
            self.emit(body, &selected, Ty::Number, index, ops)?;
            let defaults = self.record_constant(body.module, body.file, None, element)?;
            for ((score, _), value) in self.value_slots(dest, element).into_iter().zip(defaults) {
                ops.push(op_at(Self::initialize_leaf(score, value), body.file, *span));
            }
            for offset in 0..length {
                let mut then = Vec::new();
                self.copy_value(
                    dest,
                    &super::values::child(&array, &format!("i{offset}")),
                    element,
                    body.file,
                    *span,
                    &mut then,
                );
                ops.push(op_at(
                    pc::Action::Branch {
                        condition: pc::Condition::Range(pc::ScoreComparison {
                            score: selected.clone(),
                            min: Some(offset as i32),
                            max: Some(offset as i32),
                        }),
                        then,
                        otherwise: Vec::new(),
                    },
                    body.file,
                    *span,
                ));
            }
        }
        body.temp_depth = depth;
        Some(())
    }
}

impl Cx {
    pub(super) fn borrowed_element(&self, body: &BodyCx, receiver: &Expr) -> Option<Ty> {
        let binding = Self::local_of(body, receiver)?;
        let view = body.borrowed_slices.get(&binding)?;
        let source = self.local_ty(view.source);
        self.array_shape(source)
            .map(|(ty, _)| ty)
            .or_else(|| self.list_element(source))
            .or_else(|| (source == Ty::String).then_some(Ty::String))
    }

    pub(super) fn emit_slice_argument(
        &mut self,
        body: &mut BodyCx,
        dest: &pc::FieldReference,
        ty: Ty,
        value: &Expr,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<()> {
        let depth = body.temp_depth;
        let file = body.file;
        let span = value.span();
        let element = self.list_element(ty)?;
        self.value_slots(dest, ty);
        let actual = self.type_of(body, value);
        if actual == Ty::BorrowedSlice {
            let view = if let Some(local) = Self::local_of(body, value) {
                if self.borrow_locked(local, file, span) {
                    self.error(
                        "borrow",
                        file,
                        span,
                        "this collection is already mutably borrowed",
                    );
                    return None;
                }
                body.used.insert(local);
                self.references.push(Reference {
                    file,
                    span,
                    def: local,
                });
                body.borrowed_slices.get(&local)?.clone()
            } else {
                let (local, [from, to], _) = self.borrowed_slice_parts(body, value)?;
                let bounds = [self.temp(body), self.temp(body)];
                self.emit(body, &bounds[0], Ty::Number, from, ops)?;
                self.emit(body, &bounds[1], Ty::Number, to, ops)?;
                let source = if let Some(parent) = body.borrowed_slices.get(&local).cloned() {
                    self.narrow_borrowed_view(body, &parent, &bounds, span, ops);
                    parent.source
                } else {
                    local
                };
                BorrowedSlice {
                    source,
                    bounds,
                    mutable: false,
                }
            };
            let reference = self.local_ref(view.source);
            let source_ty = self.local_ty(view.source);
            let source = if let Some((array_element, _)) = self.array_shape(source_ty) {
                if !self.types_agree(file, span, element, array_element) {
                    return None;
                }
                let packed = self.temp(body);
                self.value_slots(&packed, ty);
                self.pack_value(
                    body,
                    Self::data_reference(&packed),
                    &reference,
                    source_ty,
                    span,
                    ops,
                );
                packed
            } else {
                if !self.types_agree(file, span, ty, source_ty) {
                    return None;
                }
                reference
            };
            self.copy_sequence_range(
                body,
                dest,
                &source,
                (&view.bounds[0], &view.bounds[1]),
                span,
                ops,
            );
        } else if let Some((array_element, _)) = self.array_shape(actual) {
            if !self.types_agree(file, span, element, array_element) {
                return None;
            }
            let source = self.temp(body);
            self.emit(body, &source, actual, value, ops)?;
            self.pack_value(body, Self::data_reference(dest), &source, actual, span, ops);
        } else {
            self.emit(body, dest, ty, value, ops)?;
        }
        body.temp_depth = depth;
        Some(())
    }

    pub(super) fn prepare_mutable_slice(
        &mut self,
        body: &mut BodyCx,
        stage: &pc::FieldReference,
        ty: Ty,
        value: &Expr,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<MutableSliceArgument> {
        let file = body.file;
        let span = value.span();
        let at = |action| op_at(action, file, span);
        let mut static_range = None;
        let view = if let Some(local) = Self::local_of(body, value) {
            body.used.insert(local);
            self.references.push(Reference {
                file,
                span,
                def: local,
            });
            if let Some(view) = body.borrowed_slices.get(&local) {
                view.clone()
            } else {
                let bounds = [self.temp(body), self.temp(body)];
                for (score, value) in [(bounds[0].clone(), 0), (bounds[1].clone(), i32::MAX)] {
                    ops.push(at(pc::Action::ScoreSet { score, value }));
                }
                BorrowedSlice {
                    source: local,
                    bounds,
                    mutable: matches!(
                        self.defs[local.0].info,
                        DefInfo::Local { mutable: true, .. }
                    ),
                }
            }
        } else {
            let (local, [from, to], mutable) = self.borrowed_slice_parts(body, value)?;
            let bounds = [self.temp(body), self.temp(body)];
            let parent = body.borrowed_slices.get(&local).cloned();
            if parent.is_none()
                && [from, to]
                    .into_iter()
                    .all(|bound| Self::is_const_in(body, bound))
            {
                let start = self.eval_i32(body.module, file, from, Some(Ty::Number), None)? as i32;
                let end = self.eval_i32(body.module, file, to, Some(Ty::Number), None)? as i32;
                for (score, value) in bounds.iter().cloned().zip([start, end]) {
                    ops.push(at(pc::Action::ScoreSet { score, value }));
                }
                let first = start.max(0);
                static_range = Some(first..end.max(first));
            } else {
                self.emit(body, &bounds[0], Ty::Number, from, ops)?;
                self.emit(body, &bounds[1], Ty::Number, to, ops)?;
            }
            let source = if let Some(parent) = parent {
                self.narrow_borrowed_view(body, &parent, &bounds, span, ops);
                parent.source
            } else {
                local
            };
            BorrowedSlice {
                source,
                bounds,
                mutable,
            }
        };
        let source_ty = self.local_ty(view.source);
        let array = self.array_shape(source_ty);
        let Some(element) = array
            .map(|(element, _)| element)
            .or_else(|| self.list_element(source_ty))
        else {
            self.error(
                "slice",
                file,
                span,
                "a mutable slice argument requires a writable local vector or array",
            );
            return None;
        };
        if !view.mutable {
            self.error(
                "slice",
                file,
                span,
                "a mutable slice argument requires a writable collection or view",
            );
            return None;
        }
        if !self.types_agree(file, span, self.list_element(ty)?, element) {
            return None;
        }
        body.assigned.insert(view.source);
        let source = self.local_ref(view.source);
        let (first, _) = self.effective_borrowed_bounds(body, &view, span, ops);
        let packed = if array.is_some() {
            let packed = self.temp(body);
            self.value_slots(&packed, ty);
            self.pack_value(
                body,
                Self::data_reference(&packed),
                &source,
                source_ty,
                span,
                ops,
            );
            packed
        } else {
            source.clone()
        };
        self.copy_sequence_range(
            body,
            stage,
            &packed,
            (&view.bounds[0], &view.bounds[1]),
            span,
            ops,
        );
        Some(MutableSliceArgument {
            source,
            source_ty,
            first,
            static_range,
        })
    }

    pub(super) fn write_slice_argument(
        &mut self,
        body: &mut BodyCx,
        argument: &MutableSliceArgument,
        output: &pc::FieldReference,
        span: Span,
        ops: &mut Vec<pc::Operation>,
    ) {
        let depth = body.temp_depth;
        let file = body.file;
        let at = |action| op_at(action, file, span);
        let index = self.temp(body);
        let target_index = self.temp(body);
        let count = self.temp(body);
        // Repack the source array after resuming. Unmodified elements retain
        // their values while the borrowed range is copied back.
        let packed = if let Some((element, _)) = self.array_shape(argument.source_ty) {
            let packed = self.temp(body);
            let list_ty = self.list_type(body.module, element);
            self.value_slots(&packed, list_ty);
            self.pack_value(
                body,
                Self::data_reference(&packed),
                &argument.source,
                argument.source_ty,
                span,
                ops,
            );
            packed
        } else {
            argument.source.clone()
        };
        ops.extend([
            at(pc::Action::DataRead {
                score: count.clone(),
                source: Self::data_reference(output),
            }),
            at(pc::Action::ScoreSet {
                score: index.clone(),
                value: 0,
            }),
            borrowed_score(
                file,
                span,
                &target_index,
                pc::ScoreOperator::Set,
                pc::ScoreOperand::Field(argument.first.clone()),
            ),
            at(pc::Action::While {
                condition: pc::Condition::Relation(pc::ScoreRelation {
                    left: index.clone(),
                    relation: pc::Relation::Lt,
                    right: count,
                }),
                body: vec![
                    at(pc::Action::DataModify {
                        target: Self::stored_element(&packed, &target_index),
                        operator: pc::DataModifyOperation::Set,
                        source: pc::DataOperand::Reference {
                            value: Self::stored_element(output, &index),
                        },
                    }),
                    at(pc::Action::ScoreAdd {
                        score: index,
                        value: 1,
                    }),
                    at(pc::Action::ScoreAdd {
                        score: target_index,
                        value: 1,
                    }),
                ],
            }),
        ]);
        if packed != argument.source {
            self.unpack_value(
                body,
                &argument.source,
                Self::data_reference(&packed),
                argument.source_ty,
                span,
                ops,
            );
        }
        body.temp_depth = depth;
    }

    /// Handle size and element reads before ordinary owned value dispatch.
    pub(super) fn emit_borrowed_access(
        &mut self,
        body: &mut BodyCx,
        dest: &pc::FieldReference,
        ty: Ty,
        expr: &Expr,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<Option<()>> {
        let (receiver, access) = match expr {
            Expr::Index(receiver, index, _) => (receiver.as_ref(), ViewAccess::Index(index, None)),
            Expr::Method {
                receiver,
                name,
                args,
                type_arguments,
                ..
            } => {
                let receiver = receiver.as_ref();
                self.borrowed_element(body, receiver)?;
                let access = match (name.name.as_str(), args.as_slice()) {
                    ("len", []) if type_arguments.is_empty() => ViewAccess::Len,
                    ("is_empty", []) if type_arguments.is_empty() => ViewAccess::IsEmpty,
                    ("get_or", [index, fallback])
                        if type_arguments.is_empty()
                            && index.name.is_none()
                            && fallback.name.is_none() =>
                    {
                        let (ArgValue::Expr(index), ArgValue::Expr(fallback)) =
                            (&index.value, &fallback.value)
                        else {
                            self.error(
                                "slice",
                                body.file,
                                name.span,
                                "pass an index and a fallback value",
                            );
                            return Some(None);
                        };
                        ViewAccess::Index(index, Some(fallback))
                    }
                    _ => {
                        self.error("slice", body.file, name.span, "a borrowed slice supports len(), is_empty(), and get_or(index, fallback)");
                        return Some(None);
                    }
                };
                (receiver, access)
            }
            _ => return None,
        };
        let binding = Self::local_of(body, receiver)?;
        let view = body.borrowed_slices.get(&binding)?.clone();
        let element = self.borrowed_element(body, receiver)?;
        body.used.insert(binding);
        self.references.push(Reference {
            file: body.file,
            span: receiver.span(),
            def: binding,
        });
        Some(self.read_borrowed_view(body, dest, ty, view, element, access, expr.span(), ops))
    }

    /// Clamp nested bounds to their parent's effective range and convert to
    /// absolute offsets in the immutable source collection.
    pub(super) fn narrow_borrowed_view(
        &mut self,
        body: &mut BodyCx,
        parent: &BorrowedSlice,
        bounds: &[pc::FieldReference; 2],
        span: Span,
        ops: &mut Vec<pc::Operation>,
    ) {
        let depth = body.temp_depth;
        let (first, count) = self.effective_borrowed_bounds(body, parent, span, ops);
        for bound in bounds {
            for (operator, operand) in [
                (pc::ScoreOperator::Max, pc::ScoreOperand::Value(0)),
                (
                    pc::ScoreOperator::Min,
                    pc::ScoreOperand::Field(count.clone()),
                ),
                (
                    pc::ScoreOperator::Add,
                    pc::ScoreOperand::Field(first.clone()),
                ),
            ] {
                ops.push(borrowed_score(body.file, span, bound, operator, operand));
            }
        }
        body.temp_depth = depth;
    }

    fn effective_borrowed_bounds(
        &mut self,
        body: &mut BodyCx,
        view: &BorrowedSlice,
        span: Span,
        ops: &mut Vec<pc::Operation>,
    ) -> (pc::FieldReference, pc::FieldReference) {
        let file = body.file;
        let first = self.temp(body);
        let length = self.temp(body);
        let count = self.temp(body);
        let measure = if let Some((_, array_length)) = self.array_shape(self.local_ty(view.source))
        {
            pc::Action::ScoreSet {
                score: length.clone(),
                value: array_length as i32,
            }
        } else {
            pc::Action::DataRead {
                score: length.clone(),
                source: Self::data_reference(&self.local_ref(view.source)),
            }
        };
        ops.push(op_at(measure, file, span));
        let adjust = |target: &pc::FieldReference, operator, operand| {
            borrowed_score(file, span, target, operator, operand)
        };
        let copy = |target: &pc::FieldReference, operand: pc::FieldReference| {
            adjust(
                target,
                pc::ScoreOperator::Set,
                pc::ScoreOperand::Field(operand),
            )
        };
        let max = pc::ScoreOperator::Max;
        let min = pc::ScoreOperator::Min;
        ops.extend([
            copy(&first, view.bounds[0].clone()),
            adjust(&first, max, pc::ScoreOperand::Value(0)),
            adjust(&first, min, pc::ScoreOperand::Field(length.clone())),
            copy(&count, view.bounds[1].clone()),
            adjust(&count, min, pc::ScoreOperand::Field(length)),
            adjust(&count, max, pc::ScoreOperand::Field(first.clone())),
            adjust(
                &count,
                pc::ScoreOperator::Sub,
                pc::ScoreOperand::Field(first.clone()),
            ),
        ]);
        (first, count)
    }

    #[allow(clippy::too_many_arguments)]
    fn read_borrowed_view(
        &mut self,
        body: &mut BodyCx,
        dest: &pc::FieldReference,
        ty: Ty,
        view: BorrowedSlice,
        element: Ty,
        access: ViewAccess<'_>,
        span: Span,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<()> {
        let expected = match access {
            ViewAccess::Len => Ty::Number,
            ViewAccess::IsEmpty => Ty::Bool,
            ViewAccess::Index(..) => element,
        };
        if !self.types_agree(body.file, span, ty, expected) {
            return None;
        }
        let file = body.file;
        let source = self.local_ref(view.source);
        let source_ty = self.local_ty(view.source);
        let array = self.array_shape(source_ty);
        let (first, count) = self.effective_borrowed_bounds(body, &view, span, ops);
        let adjust = |target: &pc::FieldReference, operator, operand| {
            borrowed_score(file, span, target, operator, operand)
        };
        let copy = |target: &pc::FieldReference, operand: pc::FieldReference| {
            adjust(
                target,
                pc::ScoreOperator::Set,
                pc::ScoreOperand::Field(operand),
            )
        };
        match access {
            ViewAccess::Len => ops.push(copy(dest, count)),
            ViewAccess::IsEmpty => ops.push(op_at(
                pc::Action::Branch {
                    condition: pc::Condition::Range(pc::ScoreComparison {
                        score: count,
                        min: Some(0),
                        max: Some(0),
                    }),
                    then: vec![op_at(
                        pc::Action::ScoreSet {
                            score: dest.clone(),
                            value: 1,
                        },
                        file,
                        span,
                    )],
                    otherwise: vec![op_at(
                        pc::Action::ScoreSet {
                            score: dest.clone(),
                            value: 0,
                        },
                        file,
                        span,
                    )],
                },
                file,
                span,
            )),
            ViewAccess::Index(index, fallback) => {
                let position = self.temp(body);
                self.emit(body, &position, Ty::Number, index, ops)?;
                if let Some(fallback) = fallback {
                    self.emit(body, dest, element, fallback, ops)?;
                } else {
                    let defaults = self.record_constant(body.module, file, None, element)?;
                    for ((score, _), value) in
                        self.value_slots(dest, element).into_iter().zip(defaults)
                    {
                        ops.push(op_at(Self::initialize_leaf(score, value), file, span));
                    }
                }
                let absolute = self.temp(body);
                let mut read = vec![
                    copy(&absolute, first),
                    adjust(
                        &absolute,
                        pc::ScoreOperator::Add,
                        pc::ScoreOperand::Field(position.clone()),
                    ),
                ];
                if let Some((_, array_length)) = array {
                    for offset in 0..array_length {
                        let mut then = Vec::new();
                        self.copy_value(
                            dest,
                            &super::values::child(&source, &format!("i{offset}")),
                            element,
                            file,
                            span,
                            &mut then,
                        );
                        read.push(op_at(
                            pc::Action::Branch {
                                condition: pc::Condition::Range(pc::ScoreComparison {
                                    score: absolute.clone(),
                                    min: Some(offset as i32),
                                    max: Some(offset as i32),
                                }),
                                then,
                                otherwise: Vec::new(),
                            },
                            file,
                            span,
                        ));
                    }
                } else {
                    let item = Self::stored_element(&source, &absolute);
                    if source_ty == Ty::String {
                        read.extend([
                            op_at(
                                Self::initialize_leaf(
                                    dest.clone(),
                                    super::text::LeafDefault::Data(super::text::text_value("")),
                                ),
                                file,
                                span,
                            ),
                            op_at(
                                pc::Action::DataModify {
                                    target: Self::data_reference(dest),
                                    operator: pc::DataModifyOperation::Append,
                                    source: pc::DataOperand::Reference { value: item },
                                },
                                file,
                                span,
                            ),
                        ]);
                    } else {
                        self.unpack_value(body, dest, item, element, span, &mut read);
                    }
                }
                ops.push(op_at(
                    pc::Action::Branch {
                        condition: pc::Condition::Range(pc::ScoreComparison {
                            score: position.clone(),
                            min: Some(0),
                            max: None,
                        }),
                        then: vec![op_at(
                            pc::Action::Branch {
                                condition: pc::Condition::Relation(pc::ScoreRelation {
                                    left: position,
                                    relation: pc::Relation::Lt,
                                    right: count,
                                }),
                                then: read,
                                otherwise: Vec::new(),
                            },
                            file,
                            span,
                        )],
                        otherwise: Vec::new(),
                    },
                    file,
                    span,
                ));
            }
        }
        Some(())
    }
}

enum ViewAccess<'a> {
    Len,
    IsEmpty,
    Index(&'a Expr, Option<&'a Expr>),
}

/// An assignable aggregate or leaf, with frozen indexes for indirect elements.
pub(super) struct ValueAddress {
    root: pc::FieldReference,
    projections: Vec<BorrowProjection>,
    ty: Ty,
    cells: Vec<AddressCell>,
    valid: Vec<pc::ScoreComparison>,
    possible: bool,
}

pub(super) struct MutableSliceArgument {
    source: pc::FieldReference,
    source_ty: Ty,
    first: pc::FieldReference,
    static_range: Option<std::ops::Range<i32>>,
}

impl MutableSliceArgument {
    pub(super) fn overlaps(&self, address: &ValueAddress) -> bool {
        self.source == address.root
    }

    pub(super) fn overlaps_slice(&self, other: &Self) -> bool {
        self.source == other.source
            && match (&self.static_range, &other.static_range) {
                (Some(left), Some(right)) => {
                    !left.is_empty()
                        && !right.is_empty()
                        && left.start < right.end
                        && right.start < left.end
                }
                _ => true,
            }
    }
}

enum BorrowProjection {
    Member(String),
    Index(i32),
    DynamicIndex,
}
#[derive(Clone)]
struct AddressCell {
    target: AddressTarget,
    guards: Vec<pc::ScoreComparison>,
}
#[derive(Clone)]
enum AddressTarget {
    Slots(pc::FieldReference),
    Data(pc::DataReference),
}

impl Cx {
    pub(super) fn value_address(
        &mut self,
        body: &mut BodyCx,
        expr: &Expr,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<ValueAddress> {
        self.value_address_access(body, expr, true, ops)
    }

    pub(super) fn value_address_access(
        &mut self,
        body: &mut BodyCx,
        expr: &Expr,
        write: bool,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<ValueAddress> {
        match expr {
            Expr::Path(_) | Expr::Place(_) => {
                let (reference, root, projections, ty) = match expr {
                    Expr::Path(path)
                        if path.segments.len() == 1 && path.applications.is_empty() =>
                    {
                        let local = Self::lookup_local(body, &path.last().name)?;
                        if write {
                            if !matches!(
                                self.defs[local.0].info,
                                DefInfo::Local { mutable: true, .. }
                            ) {
                                self.error(
                                    "mutability", body.file, path.span,
                                    "a mutable borrow requires a writable place; declare a local with `let mut`",
                                );
                                return None;
                            }
                            body.assigned.insert(local);
                        }
                        body.used.insert(local);
                        self.references.push(Reference {
                            file: body.file,
                            span: path.last().span,
                            def: local,
                        });
                        let reference = self.local_ref(local);
                        (
                            reference.clone(),
                            reference,
                            Vec::new(),
                            self.type_of(body, expr),
                        )
                    }
                    Expr::Place(place) => {
                        let value = self.place_value(body, place, write)?;
                        let projections = value
                            .projections
                            .into_iter()
                            .map(BorrowProjection::Member)
                            .collect();
                        (value.reference, value.root, projections, value.ty)
                    }
                    _ => return None,
                };
                Some(ValueAddress {
                    root,
                    projections,
                    ty,
                    cells: vec![AddressCell {
                        target: AddressTarget::Slots(reference),
                        guards: Vec::new(),
                    }],
                    valid: Vec::new(),
                    possible: true,
                })
            }
            Expr::Project(value, field, _) => {
                let mut address = self.value_address_access(body, value, write, ops)?;
                let Some(member) = self.record_member(address.ty, &field.name) else {
                    self.error(
                        "field",
                        body.file,
                        field.span,
                        format!("no field `{}` on this value", field.name),
                    );
                    return None;
                };
                if !self.visible(
                    body.module,
                    self.defs[member.0].module,
                    self.defs[member.0].is_pub,
                ) {
                    self.error(
                        "privacy",
                        body.file,
                        field.span,
                        format!("field `{}` is private", field.name),
                    );
                    return None;
                }
                self.references.push(Reference {
                    file: body.file,
                    span: field.span,
                    def: member,
                });
                for cell in &mut address.cells {
                    cell.target = match &cell.target {
                        AddressTarget::Slots(reference) => {
                            AddressTarget::Slots(super::values::child(reference, &field.name))
                        }
                        AddressTarget::Data(reference) => {
                            let mut reference = reference.clone();
                            reference.path.push(pc::DataProjection::Member {
                                name: field.name.clone(),
                            });
                            AddressTarget::Data(reference)
                        }
                    };
                }
                address.ty = self.field_ty(member);
                address
                    .projections
                    .push(BorrowProjection::Member(field.name.clone()));
                Some(address)
            }
            Expr::Index(value, index, _) => self.index_address(body, value, index, write, ops),
            _ => {
                self.error(
                    "mutability",
                    body.file,
                    expr.span(),
                    "this expression is not writable; use a mutable variable or State field",
                );
                None
            }
        }
    }

    fn index_address(
        &mut self,
        body: &mut BodyCx,
        value: &Expr,
        index: &Expr,
        write: bool,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<ValueAddress> {
        let Some(binding) = Self::local_of(body, value)
            .filter(|binding| body.borrowed_slices.contains_key(binding))
        else {
            let address = self.value_address_access(body, value, write, ops)?;
            let operand = if Self::is_const_in(body, index) {
                pc::ScoreOperand::Value(self.eval_i32(
                    body.module,
                    body.file,
                    index,
                    Some(Ty::Number),
                    None,
                )? as i32)
            } else {
                let selected = self.temp(body);
                self.emit(body, &selected, Ty::Number, index, ops)?;
                pc::ScoreOperand::Field(selected)
            };
            return self.resolved_index_address(body, address, operand, index.span(), ops);
        };
        let view = body.borrowed_slices[&binding].clone();
        if write && !view.mutable {
            self.error(
                "slice",
                body.file,
                value.span(),
                "this borrowed view is read-only",
            );
            return None;
        }
        body.used.insert(binding);
        body.assigned.insert(view.source);
        self.references.push(Reference {
            file: body.file,
            span: value.span(),
            def: binding,
        });
        let source = self.local_ref(view.source);
        let source_ty = self.local_ty(view.source);
        let span = index.span();
        let file = body.file;
        let (first, count) = self.effective_borrowed_bounds(body, &view, span, ops);
        let position = self.temp(body);
        self.emit(body, &position, Ty::Number, index, ops)?;
        let valid = self.temp(body);
        ops.push(op_at(
            pc::Action::ScoreSet {
                score: valid.clone(),
                value: 0,
            },
            file,
            span,
        ));
        let nonnegative = pc::ScoreComparison {
            score: position.clone(),
            min: Some(0),
            max: None,
        };
        let within = pc::ScoreRelation {
            left: position.clone(),
            relation: pc::Relation::Lt,
            right: count,
        };
        ops.push(op_at(
            pc::Action::Branch {
                condition: pc::Condition::Range(nonnegative),
                then: vec![op_at(
                    pc::Action::Branch {
                        condition: pc::Condition::Relation(within),
                        then: vec![op_at(
                            pc::Action::ScoreSet {
                                score: valid.clone(),
                                value: 1,
                            },
                            file,
                            span,
                        )],
                        otherwise: Vec::new(),
                    },
                    file,
                    span,
                )],
                otherwise: Vec::new(),
            },
            file,
            span,
        ));
        ops.push(borrowed_score(
            file,
            span,
            &first,
            pc::ScoreOperator::Add,
            pc::ScoreOperand::Field(position),
        ));
        let address = ValueAddress {
            root: source.clone(),
            projections: Vec::new(),
            ty: source_ty,
            possible: true,
            cells: vec![AddressCell {
                target: AddressTarget::Slots(source),
                guards: Vec::new(),
            }],
            valid: vec![pc::ScoreComparison {
                score: valid,
                min: Some(1),
                max: Some(1),
            }],
        };
        self.resolved_index_address(body, address, pc::ScoreOperand::Field(first), span, ops)
    }

    fn resolved_index_address(
        &mut self,
        body: &mut BodyCx,
        mut address: ValueAddress,
        index: pc::ScoreOperand,
        span: Span,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<ValueAddress> {
        address.projections.push(match &index {
            pc::ScoreOperand::Value(index) => BorrowProjection::Index(*index),
            pc::ScoreOperand::Field(_) => BorrowProjection::DynamicIndex,
        });
        if let Some(element) = self.list_element(address.ty) {
            let selected = match index {
                pc::ScoreOperand::Field(selected) => selected,
                pc::ScoreOperand::Value(offset) if offset >= 0 => {
                    let selected = self.temp(body);
                    ops.push(op_at(
                        pc::Action::ScoreSet {
                            score: selected.clone(),
                            value: offset,
                        },
                        body.file,
                        span,
                    ));
                    selected
                }
                _ => {
                    self.error(
                        "index",
                        body.file,
                        span,
                        "vector indices must be nonnegative",
                    );
                    return None;
                }
            };
            let any_valid = self.temp(body);
            ops.push(op_at(
                pc::Action::ScoreSet {
                    score: any_valid.clone(),
                    value: 0,
                },
                body.file,
                span,
            ));
            let mut cells = Vec::new();
            for mut parent in address.cells {
                let mut source = match &parent.target {
                    AddressTarget::Slots(reference) => Self::data_reference(reference),
                    AddressTarget::Data(reference) => reference.clone(),
                };
                let valid = self.storage_index_valid(body, source.clone(), &selected, span, ops);
                let guard = pc::ScoreComparison {
                    score: valid,
                    min: Some(1),
                    max: Some(1),
                };
                parent.guards.push(guard);
                let mark = vec![op_at(
                    pc::Action::ScoreSet {
                        score: any_valid.clone(),
                        value: 1,
                    },
                    body.file,
                    span,
                )];
                ops.extend(self.guard_cell(body, &parent, span, mark));
                source.path.push(pc::DataProjection::Index {
                    index: pc::ScoreOperand::Field(selected.clone()),
                });
                cells.push(AddressCell {
                    target: AddressTarget::Data(source),
                    guards: parent.guards,
                });
            }
            let mut valid = address.valid;
            valid.push(pc::ScoreComparison {
                score: any_valid,
                min: Some(1),
                max: Some(1),
            });
            return Some(ValueAddress {
                root: address.root,
                projections: address.projections,
                ty: element,
                cells,
                valid,
                possible: address.possible,
            });
        }
        let Some((element, length)) = self.array_shape(address.ty) else {
            self.error(
                "type",
                body.file,
                span,
                "mutable indexing needs an array or vector value",
            );
            return None;
        };
        let (offset, selected) = match index {
            pc::ScoreOperand::Value(offset) if offset >= 0 && (offset as usize) < length => {
                (Some(offset as usize), None)
            }
            pc::ScoreOperand::Value(offset) => {
                self.error(
                    "index",
                    body.file,
                    span,
                    format!("index {offset} is outside an array of length {length}"),
                );
                return None;
            }
            pc::ScoreOperand::Field(selected) => (None, Some(selected)),
        };
        let mut valid = address.valid;
        let possible = address.possible && length > 0;
        if let Some(selected) = &selected
            && length > 0
        {
            valid.push(pc::ScoreComparison {
                score: selected.clone(),
                min: Some(0),
                max: Some(length as i32 - 1),
            });
        }
        let mut cells = Vec::new();
        for parent in address.cells {
            if let AddressTarget::Data(reference) = &parent.target {
                let mut reference = reference.clone();
                reference.path.push(pc::DataProjection::Index {
                    index: selected.clone().map_or(
                        pc::ScoreOperand::Value(offset.unwrap_or(0) as i32),
                        pc::ScoreOperand::Field,
                    ),
                });
                cells.push(AddressCell {
                    target: AddressTarget::Data(reference),
                    guards: parent.guards,
                });
                continue;
            }
            let AddressTarget::Slots(reference) = &parent.target else {
                unreachable!()
            };
            for offset in offset.map_or(0..length, |offset| offset..offset + 1) {
                let mut guards = parent.guards.clone();
                if let Some(selected) = &selected {
                    guards.push(pc::ScoreComparison {
                        score: selected.clone(),
                        min: Some(offset as i32),
                        max: Some(offset as i32),
                    });
                }
                cells.push(AddressCell {
                    target: AddressTarget::Slots(super::values::child(
                        reference,
                        &format!("i{offset}"),
                    )),
                    guards,
                });
            }
        }
        Some(ValueAddress {
            root: address.root,
            projections: address.projections,
            ty: element,
            cells,
            valid,
            possible,
        })
    }

    pub(super) fn borrows_may_overlap(left: &ValueAddress, right: &ValueAddress) -> bool {
        if left.root.state != right.root.state || left.root.field != right.root.field {
            return false;
        }
        !left
            .projections
            .iter()
            .zip(&right.projections)
            .any(|(left, right)| match (left, right) {
                (BorrowProjection::Member(left), BorrowProjection::Member(right)) => left != right,
                (BorrowProjection::Index(left), BorrowProjection::Index(right)) => left != right,
                _ => false,
            })
    }

    pub(super) fn address_is_guarded(&self, address: &ValueAddress) -> bool {
        !address.possible || !address.valid.is_empty()
    }

    pub(super) fn address_uses_state(&self, address: &ValueAddress) -> bool {
        address.cells.iter().any(|cell| {
            let field = match &cell.target {
                AddressTarget::Slots(field) => field,
                AddressTarget::Data(data) => &data.field,
            };
            field.state.to_string() != self.locals_state_id()
        })
    }

    pub(super) fn guard_address(
        &self,
        body: &BodyCx,
        address: &ValueAddress,
        span: Span,
        mut inner: Vec<pc::Operation>,
    ) -> Vec<pc::Operation> {
        if !address.possible {
            return Vec::new();
        }
        for guard in address.valid.iter().rev() {
            inner = vec![op_at(
                pc::Action::Branch {
                    condition: pc::Condition::Range(guard.clone()),
                    then: inner,
                    otherwise: Vec::new(),
                },
                body.file,
                span,
            )];
        }
        inner
    }

    fn guard_cell(
        &self,
        body: &BodyCx,
        cell: &AddressCell,
        span: Span,
        mut inner: Vec<pc::Operation>,
    ) -> Vec<pc::Operation> {
        for guard in cell.guards.iter().rev() {
            inner = vec![op_at(
                pc::Action::Branch {
                    condition: pc::Condition::Range(guard.clone()),
                    then: inner,
                    otherwise: Vec::new(),
                },
                body.file,
                span,
            )];
        }
        inner
    }

    pub(super) fn read_address(
        &mut self,
        body: &mut BodyCx,
        dest: &pc::FieldReference,
        address: &ValueAddress,
        span: Span,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<()> {
        if self.address_is_guarded(address)
            || address.cells.len() != 1
            || !address.cells[0].guards.is_empty()
        {
            let defaults = self.record_constant(body.module, body.file, None, address.ty)?;
            for ((score, _), value) in self.value_slots(dest, address.ty).into_iter().zip(defaults)
            {
                ops.push(op_at(Self::initialize_leaf(score, value), body.file, span));
            }
        }
        for cell in &address.cells {
            let mut inner = Vec::new();
            match &cell.target {
                AddressTarget::Slots(reference) => {
                    self.copy_value(dest, reference, address.ty, body.file, span, &mut inner)
                }
                AddressTarget::Data(reference) => {
                    self.unpack_value(body, dest, reference.clone(), address.ty, span, &mut inner)
                }
            }
            let inner = self.guard_cell(body, cell, span, inner);
            ops.extend(self.guard_address(body, address, span, inner));
        }
        Some(())
    }

    pub(super) fn write_address(
        &mut self,
        body: &mut BodyCx,
        address: &ValueAddress,
        source: &pc::FieldReference,
        span: Span,
        ops: &mut Vec<pc::Operation>,
    ) {
        for cell in &address.cells {
            let mut inner = Vec::new();
            match &cell.target {
                AddressTarget::Slots(reference) => {
                    self.copy_value(reference, source, address.ty, body.file, span, &mut inner)
                }
                AddressTarget::Data(reference) => self.pack_value(
                    body,
                    reference.clone(),
                    source,
                    address.ty,
                    span,
                    &mut inner,
                ),
            }
            let inner = self.guard_cell(body, cell, span, inner);
            ops.extend(self.guard_address(body, address, span, inner));
        }
    }

    pub(super) fn lower_value_assignment(
        &mut self,
        body: &mut BodyCx,
        target: &Expr,
        operator: AssignOp,
        value: &Expr,
        ops: &mut Vec<pc::Operation>,
    ) {
        let depth = body.temp_depth;
        let span = target.span().to(value.span());
        let Some(address) = self.value_address(body, target, ops) else {
            body.temp_depth = depth;
            return;
        };
        let rhs = self.temp(body);
        if self.emit(body, &rhs, address.ty, value, ops).is_none() {
            body.temp_depth = depth;
            return;
        }
        let result = if operator == AssignOp::Set {
            rhs
        } else if address.ty == Ty::String && operator == AssignOp::Add {
            let current = self.temp(body);
            if self
                .read_address(body, &current, &address, span, ops)
                .is_none()
            {
                body.temp_depth = depth;
                return;
            }
            ops.push(op_at(Self::append_text(&current, &rhs), body.file, span));
            current
        } else {
            if !matches!(address.ty, Ty::Number | Ty::Float) {
                self.error(
                    "type",
                    body.file,
                    span,
                    "compound assignment needs a numeric element",
                );
                body.temp_depth = depth;
                return;
            }
            let current = self.temp(body);
            if self
                .read_address(body, &current, &address, span, ops)
                .is_none()
            {
                body.temp_depth = depth;
                return;
            }
            let bin = match operator {
                AssignOp::Add => BinOp::Add,
                AssignOp::Sub => BinOp::Sub,
                AssignOp::Mul => BinOp::Mul,
                AssignOp::Div => BinOp::Div,
                AssignOp::Rem => BinOp::Rem,
                AssignOp::Set => unreachable!(),
            };
            if self
                .apply(
                    body.file,
                    &current,
                    address.ty,
                    bin,
                    super::statements::Value::Read(rhs),
                    span,
                    ops,
                )
                .is_none()
            {
                body.temp_depth = depth;
                return;
            }
            current
        };
        self.write_address(body, &address, &result, span, ops);
        body.temp_depth = depth;
    }
}

impl Cx {
    pub(super) fn emit_array_method(
        &mut self,
        body: &mut BodyCx,
        dest: &pc::FieldReference,
        ty: Ty,
        expr: &Expr,
        ops: &mut Vec<pc::Operation>,
    ) -> Option<()> {
        let Expr::Method {
            receiver,
            name,
            args,
            span,
            ..
        } = expr
        else {
            unreachable!()
        };
        let array_ty = self.type_of(body, receiver);
        let (element, length) = self.array_shape(array_ty)?;
        let Some(builtin) = crate::builtins::array_method(&name.name) else {
            self.error(
                "method",
                body.file,
                name.span,
                format!("arrays have no method `{}`", name.name),
            );
            return None;
        };
        if builtin.kind != crate::builtins::BuiltinKind::Expression {
            self.error(
                "type",
                body.file,
                *span,
                "this array method does not return a value",
            );
            return None;
        }
        self.references_builtin(body.file, name.span, builtin);
        let bound = self.bind_args(body, builtin, args, *span)?;
        let result_ty = match name.name.as_str() {
            "len" => Ty::Number,
            "get_or" => element,
            _ => Ty::Bool,
        };
        if !self.types_agree(body.file, *span, ty, result_ty) {
            return None;
        }
        let depth = body.temp_depth;
        let array = self.temp(body);
        self.emit(body, &array, array_ty, receiver, ops)?;
        match name.name.as_str() {
            "len" | "is_empty" => ops.push(op_at(
                pc::Action::ScoreSet {
                    score: dest.clone(),
                    value: if name.name == "len" {
                        length as i32
                    } else {
                        i32::from(length == 0)
                    },
                },
                body.file,
                *span,
            )),
            "contains" => {
                let ArgValue::Expr(value) = &bound["value"].value else {
                    return None;
                };
                let needle = self.temp(body);
                self.emit(body, &needle, element, value, ops)?;
                ops.push(op_at(
                    pc::Action::ScoreSet {
                        score: dest.clone(),
                        value: 0,
                    },
                    body.file,
                    *span,
                ));
                let equal = self.temp(body);
                for index in 0..length {
                    let source = super::values::child(&array, &format!("i{index}"));
                    ops.push(op_at(
                        pc::Action::ScoreSet {
                            score: equal.clone(),
                            value: 1,
                        },
                        body.file,
                        *span,
                    ));
                    for ((left, leaf_ty), (right, _)) in self
                        .value_slots(&source, element)
                        .into_iter()
                        .zip(self.value_slots(&needle, element))
                    {
                        let condition = if leaf_ty == Ty::String {
                            let matched = self.temp(body);
                            ops.push(op_at(
                                pc::Action::DataEqual {
                                    score: matched.clone(),
                                    left: Self::data_reference(&left),
                                    right: Self::data_reference(&right),
                                },
                                body.file,
                                *span,
                            ));
                            pc::Condition::Range(pc::ScoreComparison {
                                score: matched,
                                min: Some(1),
                                max: Some(1),
                            })
                        } else {
                            pc::Condition::Relation(pc::ScoreRelation {
                                left,
                                relation: pc::Relation::Eq,
                                right,
                            })
                        };
                        ops.push(op_at(
                            pc::Action::Branch {
                                condition,
                                then: Vec::new(),
                                otherwise: vec![op_at(
                                    pc::Action::ScoreSet {
                                        score: equal.clone(),
                                        value: 0,
                                    },
                                    body.file,
                                    *span,
                                )],
                            },
                            body.file,
                            *span,
                        ));
                    }
                    ops.push(op_at(
                        pc::Action::Branch {
                            condition: pc::Condition::Range(pc::ScoreComparison {
                                score: equal.clone(),
                                min: Some(1),
                                max: Some(1),
                            }),
                            then: vec![op_at(
                                pc::Action::ScoreSet {
                                    score: dest.clone(),
                                    value: 1,
                                },
                                body.file,
                                *span,
                            )],
                            otherwise: Vec::new(),
                        },
                        body.file,
                        *span,
                    ));
                }
            }
            "get_or" => {
                let mut index = None;
                let mut fallback = None;
                for arg in args {
                    let ArgValue::Expr(value) = &arg.value else {
                        return None;
                    };
                    let temp = self.temp(body);
                    if std::ptr::eq(arg, bound["index"]) {
                        self.emit(body, &temp, Ty::Number, value, ops)?;
                        index = Some(temp);
                    } else {
                        self.emit(body, &temp, element, value, ops)?;
                        fallback = Some(temp);
                    }
                }
                self.copy_value(dest, &fallback?, element, body.file, *span, ops);
                let index = index?;
                for offset in 0..length {
                    let mut then = Vec::new();
                    self.copy_value(
                        dest,
                        &super::values::child(&array, &format!("i{offset}")),
                        element,
                        body.file,
                        *span,
                        &mut then,
                    );
                    ops.push(op_at(
                        pc::Action::Branch {
                            condition: pc::Condition::Range(pc::ScoreComparison {
                                score: index.clone(),
                                min: Some(offset as i32),
                                max: Some(offset as i32),
                            }),
                            then,
                            otherwise: Vec::new(),
                        },
                        body.file,
                        *span,
                    ));
                }
            }
            _ => unreachable!(),
        }
        body.temp_depth = depth;
        Some(())
    }

    pub(super) fn lower_array_statement(
        &mut self,
        body: &mut BodyCx,
        expr: &Expr,
        ops: &mut Vec<pc::Operation>,
    ) {
        let Expr::Method {
            receiver,
            name,
            args,
            span,
            ..
        } = expr
        else {
            unreachable!()
        };
        let Some(builtin) = crate::builtins::array_method(&name.name) else {
            self.error(
                "method",
                body.file,
                name.span,
                format!("arrays have no method `{}`", name.name),
            );
            return;
        };
        if name.name != "fill" {
            let ty = self.type_of(body, expr);
            let depth = body.temp_depth;
            let ignored = self.temp(body);
            self.emit(body, &ignored, ty, expr, ops);
            body.temp_depth = depth;
            return;
        }
        self.references_builtin(body.file, name.span, builtin);
        let Some(bound) = self.bind_args(body, builtin, args, *span) else {
            return;
        };
        let depth = body.temp_depth;
        let Some(address) = self.value_address(body, receiver, ops) else {
            return;
        };
        let Some((element, length)) = self.array_shape(address.ty) else {
            return;
        };
        let ArgValue::Expr(value) = &bound["value"].value else {
            self.error(
                "argument",
                body.file,
                bound["value"].span,
                "array fill needs a value expression",
            );
            return;
        };
        let replacement = self.temp(body);
        if self.emit(body, &replacement, element, value, ops).is_none() {
            body.temp_depth = depth;
            return;
        }
        let array = self.temp(body);
        self.value_slots(&array, address.ty);
        for index in 0..length {
            self.copy_value(
                &super::values::child(&array, &format!("i{index}")),
                &replacement,
                element,
                body.file,
                *span,
                ops,
            );
        }
        self.write_address(body, &address, &array, *span, ops);
        body.temp_depth = depth;
    }
}

fn borrowed_score(
    file: FileId,
    span: Span,
    target: &pc::FieldReference,
    operator: pc::ScoreOperator,
    operand: pc::ScoreOperand,
) -> pc::Operation {
    op_at(
        pc::Action::ScoreOperation {
            score: target.clone(),
            operator,
            operand,
        },
        file,
        span,
    )
}
