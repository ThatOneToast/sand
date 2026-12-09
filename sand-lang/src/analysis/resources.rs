//! Lowering for data declarations: custom items, recipes, and registry tags.

use super::*;
use crate::ast::{DataField, DataItem, DataKind, DataValue};
use crate::builtins;
use std::collections::BTreeSet;

impl Cx {
    pub(super) fn lower_data(
        &mut self,
        module: ModuleId,
        file: FileId,
        def: DefId,
        data: &DataItem,
        item: &Item,
        out: &mut pc::Module,
    ) {
        let DefInfo::Data { id, tag_type, .. } = self.defs[def.0].info.clone() else {
            return;
        };
        if let Some(attr) = item.attrs.first() {
            self.error(
                "attribute",
                file,
                attr.span,
                format!("`{}` declarations take no attributes", data.kind.keyword()),
            );
        }
        let Ok(location) = id.parse::<sand::ResourceLocation>() else {
            self.error(
                "id",
                file,
                data.name.span,
                format!("`{id}` is not a valid resource identity"),
            );
            return;
        };
        let fields = self.check_fields(file, data);
        let module_id = self.module_identity(module);
        let get = |name: &str| fields.get(name).copied();
        match data.kind {
            DataKind::Item => {
                let base =
                    get("base").and_then(|f| self.data_item_ref(module, file, &f.value, false));
                let name = get("name").map(|f| self.data_text(module, file, &f.value));
                let lore = get("lore").map(|f| match &f.value {
                    DataValue::Array(lines, _) => lines
                        .iter()
                        .map(|line| self.data_text(module, file, line))
                        .collect::<Option<Vec<_>>>(),
                    other => {
                        self.error(
                            "type",
                            file,
                            other.span(),
                            "expected a list of lines: `[\"...\"]`",
                        );
                        None
                    }
                });
                let rarity = get("rarity").map(|f| {
                    let expr = self.data_expr(file, &f.value, "a rarity such as `Rarity::Epic`")?;
                    self.vanilla_value(module, file, expr, "Rarity")
                        .map(|value| match value.as_str() {
                            "common" => pc::Rarity::Common,
                            "uncommon" => pc::Rarity::Uncommon,
                            "rare" => pc::Rarity::Rare,
                            _ => pc::Rarity::Epic,
                        })
                });
                let glint = get("glint").map(|f| self.data_bool(file, &f.value));
                let unbreakable = get("unbreakable").map(|f| self.data_bool(file, &f.value));
                let max_stack =
                    get("max_stack").map(|f| self.data_int(module, file, &f.value, 1, 99));
                let model = get("custom_model_data").map(|f| {
                    self.data_int(module, file, &f.value, i32::MIN as i64, i32::MAX as i64)
                });
                let enchantments =
                    get("enchantments").map(|f| self.data_enchantments(module, file, &f.value));
                let (
                    Some(base),
                    Some(name),
                    Some(lore),
                    Some(rarity),
                    Some(glint),
                    Some(unbreakable),
                    Some(max_stack),
                    Some(model),
                    Some(enchantments),
                ) = (
                    base,
                    name.map(|n| n.map(Some)).unwrap_or(Some(None)),
                    lore.map(|l| l.map(Some)).unwrap_or(Some(None)),
                    rarity.map(|r| r.map(Some)).unwrap_or(Some(None)),
                    glint.map(|g| g.map(Some)).unwrap_or(Some(None)),
                    unbreakable.unwrap_or(Some(false)),
                    max_stack.map(|m| m.map(Some)).unwrap_or(Some(None)),
                    model.map(|m| m.map(Some)).unwrap_or(Some(None)),
                    enchantments.unwrap_or_else(|| Some(BTreeMap::new())),
                )
                else {
                    return;
                };
                let book = match get("book") {
                    Some(field) => {
                        if base != "minecraft:written_book" {
                            self.error(
                                "item",
                                file,
                                field.key.span,
                                "`book` requires `base: Item::WrittenBook`",
                            );
                            return;
                        }
                        let Some(content) = self.data_book(module, file, &field.value) else {
                            return;
                        };
                        Some(content)
                    }
                    None => None,
                };
                self.pointers.push((
                    module_id,
                    format!("/items/{}", out.items.len()),
                    file,
                    data.name.span,
                ));
                out.items.push(pc::CustomItem {
                    id: location,
                    base,
                    name: name.unwrap_or_default(),
                    lore: lore.unwrap_or_default(),
                    glint,
                    unbreakable,
                    max_stack: max_stack.map(|m| m as u32),
                    rarity,
                    enchantments,
                    custom_model_data: model.map(|m| m as i32),
                    book,
                });
            }
            DataKind::Recipe => {
                let chosen: Vec<&str> = builtins::RECIPE_TYPES
                    .iter()
                    .copied()
                    .filter(|name| fields.contains_key(name))
                    .collect();
                let kind = match chosen.as_slice() {
                    [kind] => *kind,
                    [] => {
                        self.diagnostics.push(
                            Diagnostic::error("recipe", file, data.name.span, "a recipe needs a type")
                                .with_help("add one of `shaped`, `shapeless`, `smelting`, `blasting`, `smoking`, `campfire`, `stonecutting`, `smithing`, or `smithing_trim`"),
                        );
                        return;
                    }
                    [_, second, ..] => {
                        let span = fields[second].key.span;
                        self.error("recipe", file, span, "a recipe has exactly one type");
                        return;
                    }
                };
                for field in [
                    "key",
                    "base",
                    "addition",
                    "experience",
                    "time",
                    "trim_pattern",
                    "result",
                    "count",
                ] {
                    if let Some(f) = get(field)
                        && !builtins::recipe_accepts_field(Some(kind), field)
                    {
                        self.error(
                            "recipe",
                            file,
                            f.key.span,
                            format!("`{field}` does not apply to a `{kind}` recipe"),
                        );
                    }
                }
                let register_recipe = |this: &mut Self, recipe| {
                    this.pointers.push((
                        module_id,
                        format!("/recipes/{}", out.recipes.len()),
                        file,
                        data.name.span,
                    ));
                    out.recipes.push(recipe);
                };
                if kind == "smithing_trim" {
                    let Some((template, base, addition)) = self.data_smithing_ingredients(
                        module,
                        file,
                        fields[kind],
                        get("base"),
                        get("addition"),
                    ) else {
                        return;
                    };
                    let Some(pattern) = get("trim_pattern") else {
                        self.error(
                            "recipe",
                            file,
                            data.name.span,
                            "a smithing trim recipe needs `trim_pattern`",
                        );
                        return;
                    };
                    let parsed = match &pattern.value {
                        DataValue::Expr(Expr::Str { value, .. }) => value.parse().ok(),
                        _ => None,
                    };
                    let Some(pattern_id) = parsed else {
                        self.error(
                            "recipe",
                            file,
                            pattern.value.span(),
                            "expected a quoted trim pattern id such as `\"minecraft:sentry\"`",
                        );
                        return;
                    };
                    let recipe = pc::Recipe::SmithingTrim {
                        id: location,
                        template,
                        base,
                        addition,
                        pattern: pattern_id,
                    };
                    register_recipe(self, recipe);
                    return;
                }
                let Some(result_field) = get("result") else {
                    self.error("field", file, data.name.span, "`recipe` needs `result`");
                    return;
                };
                let result_item = self.data_item_ref(module, file, &result_field.value, true);
                let count = get("count")
                    .map(|f| self.data_int(module, file, &f.value, 1, 99))
                    .unwrap_or(Some(1));
                let (Some(item), Some(count)) = (result_item, count) else {
                    return;
                };
                let result = pc::RecipeOutput {
                    item,
                    count: count as u32,
                };
                let type_field = fields[kind];
                let recipe = match kind {
                    "shaped" => {
                        let Some(pattern) = self.data_pattern(file, &type_field.value) else {
                            return;
                        };
                        let Some(key_field) = get("key") else {
                            self.error(
                                "recipe",
                                file,
                                type_field.key.span,
                                "a shaped recipe needs a `key`",
                            );
                            return;
                        };
                        let DataValue::Object(entries, _) = &key_field.value else {
                            self.error(
                                "type",
                                file,
                                key_field.value.span(),
                                "expected `{ A: Item::..., ... }`",
                            );
                            return;
                        };
                        let mut key = BTreeMap::new();
                        let used: std::collections::BTreeSet<char> = pattern
                            .iter()
                            .flat_map(|row| row.chars())
                            .filter(|c| *c != ' ')
                            .collect();
                        for entry in entries {
                            let mut chars = entry.key.name.chars();
                            match (chars.next(), chars.next()) {
                                (Some(c), None) if used.contains(&c) => {}
                                (Some(_), None) => {
                                    self.error(
                                        "recipe",
                                        file,
                                        entry.key.span,
                                        format!("`{}` is not used in the pattern", entry.key.name),
                                    );
                                    continue;
                                }
                                _ => {
                                    self.error(
                                        "recipe",
                                        file,
                                        entry.key.span,
                                        "pattern keys are single characters",
                                    );
                                    continue;
                                }
                            }
                            if let Some(ingredient) =
                                self.data_ingredient(module, file, &entry.value)
                            {
                                key.insert(entry.key.name.clone(), ingredient);
                            }
                        }
                        for c in &used {
                            if !entries.iter().any(|e| e.key.name == c.to_string()) {
                                self.error(
                                    "recipe",
                                    file,
                                    type_field.value.span(),
                                    format!("pattern character `{c}` has no `key` entry"),
                                );
                                return;
                            }
                        }
                        pc::Recipe::Shaped {
                            id: location,
                            pattern,
                            key,
                            result,
                        }
                    }
                    "shapeless" => {
                        let DataValue::Array(values, span) = &type_field.value else {
                            self.error(
                                "type",
                                file,
                                type_field.value.span(),
                                "expected a list of ingredients",
                            );
                            return;
                        };
                        if values.is_empty() || values.len() > 9 {
                            self.error(
                                "recipe",
                                file,
                                *span,
                                "a shapeless recipe has one to nine ingredients",
                            );
                            return;
                        }
                        let ingredients: Option<Vec<String>> = values
                            .iter()
                            .map(|v| self.data_ingredient(module, file, v))
                            .collect();
                        pc::Recipe::Shapeless {
                            id: location,
                            ingredients: ingredients.unwrap_or_default(),
                            result,
                        }
                    }
                    "smithing" => {
                        let Some((template, base, addition)) = self.data_smithing_ingredients(
                            module,
                            file,
                            fields[kind],
                            get("base"),
                            get("addition"),
                        ) else {
                            return;
                        };
                        pc::Recipe::Smithing {
                            id: location,
                            template,
                            base,
                            addition,
                            result,
                        }
                    }
                    "stonecutting" => {
                        let Some(ingredient) =
                            self.data_ingredient(module, file, &type_field.value)
                        else {
                            return;
                        };
                        pc::Recipe::Stonecutting {
                            id: location,
                            ingredient,
                            result,
                        }
                    }
                    cooking => {
                        let Some(ingredient) =
                            self.data_ingredient(module, file, &type_field.value)
                        else {
                            return;
                        };
                        let experience = get("experience")
                            .map(|f| self.data_number(module, file, &f.value))
                            .unwrap_or(Some(0.0));
                        let time = get("time")
                            .map(|f| {
                                self.data_int(module, file, &f.value, 1, i32::MAX as i64)
                                    .map(Some)
                            })
                            .unwrap_or(Some(None));
                        let (Some(experience), Some(time)) = (experience, time) else {
                            return;
                        };
                        pc::Recipe::Cooking {
                            id: location,
                            method: match cooking {
                                "smelting" => pc::CookingMethod::Smelting,
                                "blasting" => pc::CookingMethod::Blasting,
                                "smoking" => pc::CookingMethod::Smoking,
                                _ => pc::CookingMethod::Campfire,
                            },
                            ingredient,
                            result,
                            experience: experience as f32,
                            time: time.map(|t| t as u32),
                        }
                    }
                };
                register_recipe(self, recipe);
            }
            DataKind::BossBar => {
                let Some(title) = get("title").and_then(|f| self.data_text(module, file, &f.value))
                else {
                    return;
                };
                let color = match get("color") {
                    Some(f) => {
                        let Some(expr) = self.data_expr(file, &f.value, "a `BossBarColor`") else {
                            return;
                        };
                        let Some(value) = self.vanilla_value(module, file, expr, "BossBarColor")
                        else {
                            return;
                        };
                        match value.as_str() {
                            "blue" => pc::BossBarColor::Blue,
                            "green" => pc::BossBarColor::Green,
                            "pink" => pc::BossBarColor::Pink,
                            "purple" => pc::BossBarColor::Purple,
                            "red" => pc::BossBarColor::Red,
                            "yellow" => pc::BossBarColor::Yellow,
                            _ => pc::BossBarColor::White,
                        }
                    }
                    None => pc::BossBarColor::White,
                };
                let style = match get("style") {
                    Some(f) => {
                        let Some(expr) = self.data_expr(file, &f.value, "a `BossBarStyle`") else {
                            return;
                        };
                        let Some(value) = self.vanilla_value(module, file, expr, "BossBarStyle")
                        else {
                            return;
                        };
                        match value.as_str() {
                            "notched_6" => pc::BossBarStyle::Notched6,
                            "notched_10" => pc::BossBarStyle::Notched10,
                            "notched_12" => pc::BossBarStyle::Notched12,
                            "notched_20" => pc::BossBarStyle::Notched20,
                            _ => pc::BossBarStyle::Progress,
                        }
                    }
                    None => pc::BossBarStyle::Progress,
                };
                let max = get("max")
                    .map(|f| self.data_int(module, file, &f.value, 1, i32::MAX as i64))
                    .unwrap_or(Some(100));
                let Some(max) = max else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/boss_bars/{}", out.boss_bars.len()),
                    file,
                    data.name.span,
                ));
                out.boss_bars.push(pc::BossBar {
                    id: location,
                    title,
                    color,
                    style,
                    max: max as u32,
                });
            }
            DataKind::Combat => {
                let Some(health) = get("health")
                    .and_then(|field| self.data_player_score(module, file, &field.value, false))
                else {
                    return;
                };
                let Some(max) =
                    get("max").and_then(|field| self.data_number(module, file, &field.value))
                else {
                    return;
                };
                let shield = get("shield")
                    .and_then(|field| self.data_player_score(module, file, &field.value, false));
                let resistance = get("resistance")
                    .and_then(|field| self.data_number(module, file, &field.value));
                let immunity = get("immunity")
                    .and_then(|field| self.data_state_cooldown(module, file, &field.value));
                let critical = get("critical").and_then(|field| {
                    let fields = self.data_object_fields(
                        file,
                        &field.value,
                        "critical hit",
                        &["when", "multiplier"],
                        &[],
                    )?;
                    let when = self.data_boolean_state(module, file, fields.get("when")?)?;
                    let multiplier = self.data_number(module, file, fields.get("multiplier")?)?;
                    Some(pc::CombatCritical { when, multiplier })
                });
                let mut callback = |name| {
                    get(name).and_then(|field| self.data_callback(module, file, &field.value))
                };
                let (hit, defeat, healed) =
                    (callback("hit"), callback("defeat"), callback("healed"));
                self.pointers.push((
                    module_id,
                    format!("/combats/{}", out.combats.len()),
                    file,
                    data.name.span,
                ));
                out.combats.push(pc::CombatDefinition {
                    id: location,
                    health,
                    max,
                    shield,
                    resistance,
                    immunity,
                    critical,
                    hit,
                    defeat,
                    healed,
                });
            }
            DataKind::Ability => {
                let Some(ticks) = get("ticks").and_then(|field| {
                    self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))
                }) else {
                    return;
                };
                let when = get("when")
                    .and_then(|field| self.data_boolean_state(module, file, &field.value));
                let start =
                    get("start").and_then(|field| self.data_callback(module, file, &field.value));
                let cost = get("cost").and_then(|field| {
                    let fields = self.data_object_fields(
                        file,
                        &field.value,
                        "ability cost",
                        &["balance", "amount"],
                        &[],
                    )?;
                    let balance =
                        self.data_player_score(module, file, fields.get("balance")?, false)?;
                    let amount =
                        self.data_int(module, file, fields.get("amount")?, 0, i64::from(i32::MAX))?
                            as u32;
                    Some(pc::AbilityCost { balance, amount })
                });
                let cooldown = get("cooldown")
                    .and_then(|field| self.data_state_cooldown(module, file, &field.value));
                let projectile = get("projectile").and_then(|field| {
                    let expr = self.data_expr(file, &field.value, "a projectile")?;
                    if let Some((_, id)) = self.declared(module, file, expr, DefKind::Projectile) {
                        id.parse().ok()
                    } else {
                        self.error("type", file, expr.span(), "expected a declared projectile");
                        None
                    }
                });
                self.pointers.push((
                    module_id,
                    format!("/abilities/{}", out.abilities.len()),
                    file,
                    data.name.span,
                ));
                out.abilities.push(pc::AbilityDefinition {
                    id: location,
                    ticks: ticks as u32,
                    when,
                    start,
                    cost,
                    cooldown,
                    projectile,
                });
            }
            DataKind::Progression => {
                let Some(objectives) = get("objectives")
                    .and_then(|field| self.data_progression_objectives(module, file, &field.value))
                else {
                    return;
                };
                let Some(progress) = get("progress").and_then(|field| {
                    self.data_progress_field(module, file, &field.value, objectives.len())
                }) else {
                    return;
                };
                let branches = get("branches")
                    .and_then(|field| {
                        self.data_progression_branches(module, file, &field.value, objectives.len())
                    })
                    .unwrap_or_default();
                self.pointers.push((
                    module_id,
                    format!("/progressions/{}", out.progressions.len()),
                    file,
                    data.name.span,
                ));
                out.progressions.push(pc::ProgressionDefinition {
                    id: location,
                    progress,
                    objectives,
                    branches,
                });
            }
            DataKind::Scene => {
                let Some(ticks) = get("ticks").and_then(|field| {
                    self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))
                }) else {
                    return;
                };
                let Some(parts) = get("parts")
                    .and_then(|field| self.data_scene_parts(module, file, &field.value))
                else {
                    return;
                };
                let follow = get("follow")
                    .map(|field| self.data_bool(file, &field.value))
                    .unwrap_or(Some(false));
                let keyframes = get("keyframes")
                    .map(|field| self.data_scene_keyframes(module, file, &field.value))
                    .unwrap_or_else(|| Some(Vec::new()));
                let (Some(follow), Some(keyframes)) = (follow, keyframes) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/scenes/{}", out.scenes.len()),
                    file,
                    data.name.span,
                ));
                out.scenes.push(pc::SceneDefinition {
                    id: location,
                    ticks: ticks as u32,
                    follow,
                    parts,
                    keyframes,
                });
            }
            DataKind::Job => {
                let mut integer = |name, max| {
                    get(name).and_then(|field| {
                        self.data_int(module, file, &field.value, 1, max)
                            .map(|value| value as u32)
                    })
                };
                let (Some(ticks), Some(count)) = (
                    integer("ticks", i64::from(i32::MAX)),
                    integer("count", i64::from(i32::MAX)),
                ) else {
                    return;
                };
                let per_tick = integer("per_tick", 64);
                let capacity = integer("capacity", i64::from(i32::MAX));
                let Some((step, index)) =
                    get("step").and_then(|field| self.data_job_step(module, file, &field.value))
                else {
                    return;
                };
                let complete = get("complete")
                    .and_then(|field| self.data_callback(module, file, &field.value));
                self.pointers.push((
                    module_id,
                    format!("/jobs/{}", out.jobs.len()),
                    file,
                    data.name.span,
                ));
                out.jobs.push(pc::JobDefinition {
                    id: location,
                    ticks,
                    count,
                    per_tick,
                    capacity,
                    index,
                    step,
                    complete,
                });
            }
            DataKind::Session => {
                let Some(progression) = get("progression").and_then(|field| {
                    let expr = self.data_expr(file, &field.value, "a progression")?;
                    if let Some((_, id)) = self.declared(module, file, expr, DefKind::Progression) {
                        id.parse().ok()
                    } else {
                        self.error("type", file, expr.span(), "expected a declared progression");
                        None
                    }
                }) else {
                    return;
                };
                let Some(ticks) = get("ticks").and_then(|field| {
                    self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))
                }) else {
                    return;
                };
                let every = get("every")
                    .and_then(|field| {
                        self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))
                    })
                    .map(|value| value as u32);
                self.pointers.push((
                    module_id,
                    format!("/sessions/{}", out.sessions.len()),
                    file,
                    data.name.span,
                ));
                out.sessions.push(pc::SessionDefinition {
                    id: location,
                    progression,
                    ticks: ticks as u32,
                    every,
                });
            }
            DataKind::Projectile => {
                let Some(ticks) = get("ticks").and_then(|field| {
                    self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))
                }) else {
                    return;
                };
                let mut number = |name, max: f64| {
                    let field = get(name)?;
                    let value = self.data_number(module, file, &field.value)?;
                    let min = if name == "damage" { 0.0 } else { 0.001 };
                    if !(min..=max).contains(&value) {
                        self.error(
                            "range",
                            file,
                            field.value.span(),
                            format!("`{name}` must be in {min}..={max}"),
                        );
                        return None;
                    }
                    Some(value)
                };
                let speed = number("speed", 16.0);
                let radius = number("radius", 8.0);
                let damage = number("damage", f64::from(f32::MAX));
                let target = get("target")
                    .and_then(|field| self.data_entity_type(module, file, &field.value));
                let hit =
                    get("hit").and_then(|field| self.data_callback(module, file, &field.value));
                self.pointers.push((
                    module_id,
                    format!("/projectiles/{}", out.projectiles.len()),
                    file,
                    data.name.span,
                ));
                out.projectiles.push(pc::ProjectileDefinition {
                    id: location,
                    ticks: ticks as u32,
                    speed,
                    radius,
                    target,
                    damage,
                    hit,
                });
            }
            DataKind::Menu => {
                let Some(title) =
                    get("title").and_then(|field| self.data_text(module, file, &field.value))
                else {
                    return;
                };
                let Some(ticks) = get("ticks").and_then(|field| {
                    self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))
                }) else {
                    return;
                };
                let page_size = get("page_size")
                    .and_then(|field| self.data_int(module, file, &field.value, 1, 64))
                    .map(|value| value as u32);
                let select =
                    get("select").and_then(|field| self.data_text(module, file, &field.value));
                let Some(choices) = get("choices")
                    .and_then(|field| self.data_menu_choices(module, file, &field.value))
                else {
                    return;
                };
                let views = match get("views") {
                    Some(field) => {
                        let Some(views) = self.data_menu_views(module, file, &field.value) else {
                            return;
                        };
                        views
                    }
                    None => Vec::new(),
                };
                let start = get("start")
                    .and_then(|field| self.data_label_name(file, &field.value, "menu", "view"));
                let while_open = get("while_open")
                    .and_then(|field| self.data_boolean_state(module, file, &field.value));
                self.pointers.push((
                    module_id,
                    format!("/menus/{}", out.menus.len()),
                    file,
                    data.name.span,
                ));
                out.menus.push(pc::MenuDefinition {
                    id: location,
                    title,
                    ticks: ticks as u32,
                    page_size,
                    select,
                    choices,
                    views,
                    start,
                    while_open,
                });
            }
            DataKind::Hud => {
                let Some(ticks) = get("ticks").and_then(|field| {
                    self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))
                }) else {
                    return;
                };
                if get("actionbar").is_none() && get("bossbar").is_none() {
                    self.error(
                        "hud",
                        file,
                        data.name.span,
                        "a HUD needs an actionbar or a boss bar",
                    );
                    return;
                }
                let every = get("every")
                    .and_then(|field| {
                        self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))
                    })
                    .map(|value| value as u32);
                let actionbar = get("actionbar")
                    .and_then(|field| self.data_text(module, file, &field.value))
                    .unwrap_or_default();
                let bossbar = get("bossbar")
                    .and_then(|field| self.data_hud_bossbar(module, file, &field.value));
                self.pointers.push((
                    module_id,
                    format!("/huds/{}", out.huds.len()),
                    file,
                    data.name.span,
                ));
                out.huds.push(pc::HudDefinition {
                    id: location,
                    ticks: ticks as u32,
                    every,
                    actionbar,
                    bossbar,
                });
            }
            DataKind::Archetype => {
                let Some(archetype) = self.data_archetype(module, file, location, get) else {
                    return;
                };
                let pointer = format!("/archetypes/{}", out.archetypes.len());
                if let Some(field) = get("bindings")
                    && let DataValue::Array(entries, _) = &field.value
                {
                    for (index, entry) in entries.iter().enumerate() {
                        let binding = format!("{pointer}/bindings/{index}");
                        if let DataValue::Object(fields, _) = entry {
                            for field in fields {
                                let name = if field.key.name == "health" {
                                    "value"
                                } else {
                                    &field.key.name
                                };
                                self.pointers.push((
                                    module_id.clone(),
                                    format!("{binding}/{name}"),
                                    file,
                                    field.value.span(),
                                ));
                            }
                        }
                        self.pointers
                            .push((module_id.clone(), binding, file, entry.span()));
                    }
                }
                self.pointers
                    .push((module_id, pointer, file, data.name.span));
                out.archetypes.push(archetype);
            }
            DataKind::Vfx => {
                let Some(field) = get("cues") else { return };
                let Some(cues) = self.data_vfx(module, file, &field.value) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/functions/{}/body", out.functions.len()),
                    file,
                    field.value.span(),
                ));
                out.functions.push(pc::Function {
                    id: location,
                    context: pc::ExecutionContext::Server,
                    body: vec![op_at(
                        pc::Action::PlayVfx { cues },
                        file,
                        field.value.span(),
                    )],
                });
            }
            DataKind::StatusEffect => {
                let Some(ticks) = get("ticks").and_then(|field| {
                    self.data_int(module, file, &field.value, 1, i32::MAX as i64)
                }) else {
                    return;
                };
                let stacks = get("stacks")
                    .and_then(|field| self.data_int(module, file, &field.value, 1, 128))
                    .map(|count| count as u32);
                let mut callback = |name| {
                    get(name).and_then(|field| self.data_callback(module, file, &field.value))
                };
                let status = pc::StatusEffectDefinition {
                    id: location,
                    ticks: ticks as u32,
                    stacks,
                    start: callback("start"),
                    tick: callback("tick"),
                    stop: callback("stop"),
                };
                self.pointers.push((
                    module_id,
                    format!("/status_effects/{}", out.status_effects.len()),
                    file,
                    data.name.span,
                ));
                out.status_effects.push(status);
            }
            DataKind::Roster => {
                let Some(roster) = self.data_roster(module, file, def, location, get) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/rosters/{}", out.rosters.len()),
                    file,
                    data.name.span,
                ));
                out.rosters.push(roster);
            }
            DataKind::Encounter => {
                let Some(encounter) = self.data_encounter(module, file, location, get) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/encounters/{}", out.encounters.len()),
                    file,
                    data.name.span,
                ));
                out.encounters.push(encounter);
            }
            DataKind::Checkpoint => {
                let Some(checkpoint) = self.data_checkpoint(module, file, location, get) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/checkpoints/{}", out.checkpoints.len()),
                    file,
                    data.name.span,
                ));
                out.checkpoints.push(checkpoint);
            }
            DataKind::InventoryTransfer => {
                use sand::inventory::InventoryIndex;
                let max = i64::from(InventoryIndex::MAX);
                let Some(from) =
                    get("from").and_then(|field| self.data_int(module, file, &field.value, 0, max))
                else {
                    return;
                };
                let Some(to) =
                    get("to").and_then(|field| self.data_int(module, file, &field.value, 0, max))
                else {
                    return;
                };
                if from == to {
                    self.error(
                        "inventory transfer",
                        file,
                        get("to").expect("checked").value.span(),
                        "source and destination must be distinct numbered player slots",
                    );
                    return;
                }
                let amount = get("amount")
                    .and_then(|field| self.data_int(module, file, &field.value, 1, 99))
                    .map(|value| value as u32);
                let success =
                    get("success").and_then(|field| self.data_callback(module, file, &field.value));
                let rejected = get("rejected")
                    .and_then(|field| self.data_callback(module, file, &field.value));
                self.pointers.push((
                    module_id,
                    format!("/inventory_transfers/{}", out.inventory_transfers.len()),
                    file,
                    data.name.span,
                ));
                out.inventory_transfers
                    .push(pc::InventoryTransferDefinition {
                        id: location,
                        from: InventoryIndex::new(from as u8).expect("checked slot index"),
                        to: InventoryIndex::new(to as u8).expect("checked slot index"),
                        amount,
                        success,
                        rejected,
                    });
            }
            DataKind::StructureTemplate => {
                use sand::registration::DatapackComponent;
                let Some(field) = get("source") else {
                    return;
                };
                let Some(Expr::Str {
                    value: source,
                    span,
                    ..
                }) = self.data_expr(file, &field.value, "a quoted relative .nbt path")
                else {
                    self.error(
                        "type",
                        file,
                        field.value.span(),
                        "expected a quoted relative .nbt path",
                    );
                    return;
                };
                let template = sand::component::StructureTemplate::new(location.clone(), source);
                if let Err(error) = template.validate() {
                    self.error("structure", file, *span, error.to_string());
                    return;
                }
                if source.starts_with("__sand_dependencies/") {
                    self.error("structure", file, *span, "reserved structure asset path");
                    return;
                }
                let key = self.package.asset_key(module, source);
                if let Some(Err(error)) = self.package.structure_assets.get(&key) {
                    self.error(
                        "io",
                        file,
                        *span,
                        format!("cannot read structure asset `{source}`: {error}"),
                    );
                    return;
                }
                self.pointers.push((
                    module_id,
                    format!("/structure_templates/{}", out.structure_templates.len()),
                    file,
                    *span,
                ));
                out.structure_templates.push(if key == *source {
                    template
                } else {
                    sand::component::StructureTemplate::new(location, key)
                });
            }
            DataKind::Biome => {
                let precipitation =
                    get("precipitation").and_then(|field| self.data_bool(file, &field.value));
                let temperature = get("temperature")
                    .and_then(|field| self.data_biome_number(module, file, &field.value));
                let downfall = get("downfall").and_then(|field| {
                    let value = self.data_biome_number(module, file, &field.value)?;
                    if !(0.0..=1.0).contains(&value) {
                        self.error(
                            "range",
                            file,
                            field.value.span(),
                            "downfall must be between zero and one",
                        );
                        return None;
                    }
                    Some(value)
                });
                let features = match get("features") {
                    Some(field) => match self.data_biome_features(module, file, &field.value) {
                        Some(features) => features,
                        None => return,
                    },
                    None => BTreeMap::new(),
                };
                let carvers = if let Some(field) = get("carvers") {
                    let DataValue::Array(entries, _) = &field.value else {
                        self.error(
                            "biome",
                            file,
                            field.value.span(),
                            "expected a list of carver names",
                        );
                        return;
                    };
                    let Some(carvers) = entries
                        .iter()
                        .map(|entry| {
                            self.data_worldgen_reference(
                                module,
                                file,
                                entry,
                                DefKind::ConfiguredCarver,
                            )
                            .map(Into::into)
                        })
                        .collect::<Option<Vec<_>>>()
                    else {
                        return;
                    };
                    carvers
                } else {
                    Vec::new()
                };
                let mut color =
                    |name| get(name).and_then(|field| self.data_biome_color(file, &field.value));
                let biome = pc::CustomBiome {
                    id: location,
                    precipitation,
                    temperature,
                    downfall,
                    fog_color: color("fog_color"),
                    water_color: color("water_color"),
                    water_fog_color: color("water_fog_color"),
                    sky_color: color("sky_color"),
                    grass_color: color("grass_color"),
                    foliage_color: color("foliage_color"),
                    spawners: get("spawners")
                        .and_then(|field| self.data_biome_spawners(module, file, &field.value))
                        .unwrap_or_default(),
                    features,
                    carvers,
                    spawn_costs: get("spawn_costs")
                        .and_then(|field| self.data_biome_spawn_costs(module, file, &field.value))
                        .unwrap_or_default(),
                };
                self.pointers.push((
                    module_id,
                    format!("/biomes/{}", out.biomes.len()),
                    file,
                    data.name.span,
                ));
                out.biomes.push(biome);
            }
            DataKind::ConfiguredCarver => {
                let (Some(probability), Some(min), Some(max)) =
                    (get("probability"), get("min_y"), get("max_y"))
                else {
                    return;
                };
                let (Some(probability), Some(min_y), Some(max_y)) = (
                    self.data_biome_number(module, file, &probability.value),
                    self.data_int(module, file, &min.value, -2032, 2031),
                    self.data_int(module, file, &max.value, -2032, 2031),
                ) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/cave_carvers/{}", out.cave_carvers.len()),
                    file,
                    data.name.span,
                ));
                out.cave_carvers.push(pc::CaveCarver {
                    id: location,
                    probability,
                    min_y: min_y as i32,
                    max_y: max_y as i32,
                });
            }
            DataKind::ConfiguredFeature => {
                let span = data.name.span;
                let Some(feature) = self.data_configured_feature(module, file, location, span, get)
                else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/configured_features/{}", out.configured_features.len()),
                    file,
                    span,
                ));
                out.configured_features.push(feature);
            }
            DataKind::PlacedFeature => {
                let Some(feature) = self.data_placed_feature(module, file, location, get) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/placed_features/{}", out.placed_features.len()),
                    file,
                    data.name.span,
                ));
                out.placed_features.push(feature);
            }
            DataKind::Noise => {
                let Some((octave, amplitudes)) = (|| {
                    let octave = self.data_int(
                        module,
                        file,
                        &get("first_octave")?.value,
                        i64::from(i32::MIN),
                        i64::from(i32::MAX),
                    )?;
                    let amplitudes = &get("amplitudes")?.value;
                    let DataValue::Array(values, _) = amplitudes else {
                        self.error(
                            "noise",
                            file,
                            amplitudes.span(),
                            "expected an array of amplitudes",
                        );
                        return None;
                    };
                    let amplitudes = values
                        .iter()
                        .map(|value| self.data_number(module, file, value))
                        .collect::<Option<Vec<_>>>()?;
                    Some((octave, amplitudes))
                })() else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/noises/{}", out.noises.len()),
                    file,
                    data.name.span,
                ));
                out.noises.push(sand::component::Noise::new(
                    location,
                    octave as i32,
                    amplitudes,
                ));
            }
            DataKind::DensityFunction => {
                let Some(expr) = get("value")
                    .and_then(|field| self.data_density_expr(module, file, &field.value, 0))
                else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/density_functions/{}", out.density_functions.len()),
                    file,
                    data.name.span,
                ));
                out.density_functions
                    .push(sand::component::DensityFunction::new(location, expr));
            }
            DataKind::Terrain => {
                let Some(terrain) = self.data_noise_terrain(module, file, location, get) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/noise_terrains/{}", out.noise_terrains.len()),
                    file,
                    data.name.span,
                ));
                out.noise_terrains.push(terrain);
            }
            DataKind::OreFeature => {
                let Some(feature) = self.data_ore_feature(module, file, location, get) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/ore_features/{}", out.ore_features.len()),
                    file,
                    data.name.span,
                ));
                out.ore_features.push(feature);
            }
            DataKind::JigsawStructure => {
                let Some(structure) = self.data_jigsaw_structure(module, file, location, get)
                else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/jigsaw_structures/{}", out.jigsaw_structures.len()),
                    file,
                    data.name.span,
                ));
                out.jigsaw_structures.push(structure);
            }
            DataKind::TemplatePool => {
                let Some(pool) = self.data_template_pool(module, file, location, get) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/template_pools/{}", out.template_pools.len()),
                    file,
                    data.name.span,
                ));
                out.template_pools.push(pool);
            }
            DataKind::StructureSet => {
                let Some(structure_set) =
                    self.data_structure_set(module, file, location, data.name.span, get)
                else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/structure_sets/{}", out.structure_sets.len()),
                    file,
                    data.name.span,
                ));
                out.structure_sets.push(structure_set);
            }
            DataKind::DimensionType => {
                let Some(dimension_type) = self.data_dimension_type(module, file, location, get)
                else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/dimension_types/{}", out.dimension_types.len()),
                    file,
                    data.name.span,
                ));
                out.dimension_types.push(dimension_type);
            }
            DataKind::Dimension => {
                let checkerboard = get("biomes");
                let climate = get("climate_biomes");
                let scale = get("biome_scale");
                let standard_biomes = get("biome_source");
                if let Some(field) = standard_biomes.or(climate)
                    && (get("noise_settings").is_none()
                        || get("biome").is_some()
                        || checkerboard.is_some()
                        || (standard_biomes.is_some() && climate.is_some()))
                {
                    self.error(
                        "dimension",
                        file,
                        field.key.span,
                        "vanilla and climate biome sources require noise settings and exclude other biome sources",
                    );
                    return;
                }
                if let Some(field) = checkerboard {
                    if get("noise_settings").is_none() || get("biome").is_some() {
                        self.error(
                            "dimension",
                            file,
                            field.key.span,
                            "checkerboard biomes require noise settings and exclude the fixed biome field",
                        );
                        return;
                    }
                } else if let Some(field) = scale {
                    self.error(
                        "dimension",
                        file,
                        field.key.span,
                        "a biome scale requires checkerboard biomes",
                    );
                    return;
                }
                let biome = if let Some(field) = get("biome") {
                    let Some(biome) = self
                        .data_expr(file, &field.value, "a biome")
                        .and_then(|expr| self.vanilla_value(module, file, expr, "Biome"))
                        .and_then(|id| id.parse::<sand::ResourceLocation>().ok())
                    else {
                        return;
                    };
                    biome.into()
                } else {
                    sand::registry::BiomeId::minecraft("plains").expect("valid built-in id")
                };
                let dimension_type = if let Some(field) = get("type") {
                    let Some(id) = self
                        .data_expr(file, &field.value, "a dimension type")
                        .and_then(|expr| self.vanilla_value(module, file, expr, "DimensionType"))
                        .and_then(|id| id.parse::<sand::ResourceLocation>().ok())
                    else {
                        return;
                    };
                    id.into()
                } else {
                    sand::registry::DimensionTypeId::minecraft("overworld")
                        .expect("valid built-in id")
                };
                let dimension = match (get("layers"), get("noise_settings")) {
                    (Some(field), None) => {
                        let Some(layers) = self.data_flat_layers(module, file, &field.value) else {
                            return;
                        };
                        let mut flat = sand::component::FlatGenerator::new(layers).biome(biome);
                        if let Some(field) = get("structures") {
                            let Some(structures) = self.data_bool(file, &field.value) else {
                                return;
                            };
                            flat = flat.with_structures(structures);
                        }
                        pc::DimensionDefinition::Flat(pc::FlatDimension {
                            id: location,
                            dimension_type,
                            flat,
                        })
                    }
                    (None, Some(field)) => {
                        if let Some(structures) = get("structures") {
                            self.error(
                                "dimension",
                                file,
                                structures.key.span,
                                "the structures switch requires flat layers",
                            );
                            return;
                        }
                        let Some(noise_settings) = self.data_worldgen_reference(
                            module,
                            file,
                            &field.value,
                            DefKind::Terrain,
                        ) else {
                            return;
                        };
                        let biome_source = if let Some(field) = standard_biomes {
                            let Some(source) = self
                                .data_worldgen_option::<sand::component::BiomeSource>(
                                    file,
                                    &field.value,
                                    "biome source",
                                )
                            else {
                                return;
                            };
                            source
                        } else if let Some(field) = climate {
                            let Some(source) = self.data_climate_biomes(module, file, &field.value)
                            else {
                                return;
                            };
                            source
                        } else if let Some(field) = checkerboard {
                            let Some(source) = self.data_checkerboard(
                                module,
                                file,
                                &field.value,
                                scale.map(|f| &f.value),
                            ) else {
                                return;
                            };
                            source
                        } else {
                            sand::component::BiomeSource::Fixed(biome)
                        };
                        pc::DimensionDefinition::Noise(pc::NoiseDimension {
                            id: location,
                            dimension_type,
                            biome_source,
                            noise_settings: noise_settings.into(),
                        })
                    }
                    _ => {
                        self.error(
                            "dimension",
                            file,
                            data.name.span,
                            "a dimension requires exactly one of `layers` and `noise_settings`",
                        );
                        return;
                    }
                };
                self.pointers.push((
                    module_id,
                    format!("/dimensions/{}", out.dimensions.len()),
                    file,
                    data.name.span,
                ));
                out.dimensions.push(dimension);
            }
            DataKind::Dialog => {
                let Some(title) =
                    get("title").and_then(|field| self.data_text(module, file, &field.value))
                else {
                    return;
                };
                let body = match get("body").map(|field| &field.value) {
                    Some(DataValue::Array(lines, _)) => {
                        let Some(lines) = lines
                            .iter()
                            .map(|line| self.data_text(module, file, line))
                            .collect::<Option<Vec<_>>>()
                        else {
                            return;
                        };
                        lines
                    }
                    Some(other) => {
                        self.error(
                            "dialog",
                            file,
                            other.span(),
                            "dialog body must be a list of text blocks",
                        );
                        return;
                    }
                    None => Vec::new(),
                };
                let Some(button) = get("button")
                    .map(|field| self.data_text(module, file, &field.value))
                    .unwrap_or_else(|| Some(Vec::new()))
                else {
                    return;
                };
                let confirmation = get("confirmation")
                    .map(|field| self.data_bool(file, &field.value))
                    .unwrap_or(Some(false));
                let Some(confirmation) = confirmation else {
                    return;
                };
                let choices = if let Some(field) = get("choices") {
                    let DataValue::Array(entries, _) = &field.value else {
                        self.error(
                            "dialog",
                            file,
                            field.span,
                            "expected an array of dialog choices",
                        );
                        return;
                    };
                    if entries.is_empty() || entries.len() > 16 || get("button").is_some() {
                        self.error(
                            "dialog",
                            file,
                            field.span,
                            "use one to sixteen choices without a notice button",
                        );
                        return;
                    }
                    let choices = entries
                        .iter()
                        .map(|entry| {
                            let fields = self.data_object_fields(
                                file,
                                entry,
                                "dialog choice",
                                &["label"],
                                &["open"],
                            )?;
                            let label = self.data_text(module, file, fields.get("label")?)?;
                            let destination = if let Some(value) = fields.get("open") {
                                Some(self.data_worldgen_reference(
                                    module,
                                    file,
                                    value,
                                    DefKind::Dialog,
                                )?)
                            } else {
                                None
                            };
                            Some((label, destination))
                        })
                        .collect::<Option<Vec<_>>>();
                    let Some(choices) = choices else {
                        return;
                    };
                    choices
                } else {
                    Vec::new()
                };
                if confirmation && choices.len() != 2 {
                    self.error(
                        "dialog",
                        file,
                        data.name.span,
                        "a confirmation needs exactly two choices",
                    );
                    return;
                }
                self.pointers.push((
                    module_id,
                    format!("/dialogs/{}", out.dialogs.len()),
                    file,
                    data.name.span,
                ));
                out.dialogs.push(pc::NoticeDialog {
                    id: location,
                    title,
                    body,
                    button,
                    choices,
                    confirmation,
                });
            }
            DataKind::Advancement => {
                let Some(criteria) = get("criteria")
                    .and_then(|field| self.data_advancement_criteria(module, file, &field.value))
                else {
                    return;
                };
                let display = match get("display") {
                    Some(field) => {
                        let Some(display) =
                            self.data_advancement_display(module, file, &field.value)
                        else {
                            return;
                        };
                        Some(display)
                    }
                    None => None,
                };
                let require_any = get("require_any")
                    .map(|field| self.data_bool(file, &field.value))
                    .unwrap_or(Some(false));
                let experience = get("experience")
                    .map(|field| self.data_int(module, file, &field.value, 0, i32::MAX as i64))
                    .unwrap_or(Some(0));
                let (Some(require_any), Some(experience)) = (require_any, experience) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/advancements/{}", out.advancements.len()),
                    file,
                    data.name.span,
                ));
                out.advancements.push(pc::Advancement {
                    id: location,
                    display,
                    criteria,
                    require_any,
                    experience: experience as i32,
                });
            }
            DataKind::Predicate => {
                let option = |cx: &mut Cx, field, registry| match get(field) {
                    Some(field) => {
                        let expr = cx.data_expr(file, &field.value, "a typed predicate value")?;
                        cx.vanilla_value(module, file, expr, registry).map(Some)
                    }
                    None => Some(None),
                };
                let (Some(block), Some(biome), Some(dimension)) = (
                    option(self, "block", "Block"),
                    option(self, "biome", "Biome"),
                    option(self, "dimension", "Dimension"),
                ) else {
                    return;
                };
                let weather = match get("weather") {
                    Some(field) => {
                        let Some(weather) = self.data_weather(module, file, &field.value) else {
                            return;
                        };
                        Some(weather)
                    }
                    None => None,
                };
                let chance = match get("chance") {
                    Some(field) => {
                        let Some(chance) =
                            self.data_probability(module, file, &field.value, "predicate")
                        else {
                            return;
                        };
                        Some(chance)
                    }
                    None => None,
                };
                if block.is_none()
                    && biome.is_none()
                    && dimension.is_none()
                    && weather.is_none()
                    && chance.is_none()
                {
                    self.error(
                        "predicate",
                        file,
                        data.name.span,
                        "a world predicate needs at least one condition",
                    );
                    return;
                }
                self.pointers.push((
                    module_id,
                    format!("/predicates/{}", out.predicates.len()),
                    file,
                    data.name.span,
                ));
                out.predicates.push(pc::WorldPredicate {
                    id: location,
                    biome,
                    block,
                    dimension: dimension.and_then(|id| id.parse().ok()),
                    weather,
                    chance,
                });
            }
            DataKind::DamageType => {
                let Some(message) = get("message_id") else {
                    return;
                };
                let DataValue::Expr(Expr::Str {
                    value: message_id,
                    span,
                    ..
                }) = &message.value
                else {
                    self.error(
                        "type",
                        file,
                        message.value.span(),
                        "expected a literal death message id",
                    );
                    return;
                };
                if message_id.trim().is_empty() || message_id.chars().any(char::is_control) {
                    self.error(
                        "value",
                        file,
                        *span,
                        "a death message id must contain text without control characters",
                    );
                    return;
                }
                let exhaustion = match get("exhaustion") {
                    Some(field) => match self.data_number(module, file, &field.value) {
                        Some(value) if value >= 0.0 && (value as f32).is_finite() => value as f32,
                        Some(_) => {
                            self.error(
                                "range",
                                file,
                                field.value.span(),
                                "exhaustion must be finite and non-negative",
                            );
                            return;
                        }
                        None => return,
                    },
                    None => 0.0,
                };
                let option = |cx: &mut Cx, field, registry| {
                    let Some(field) = get(field) else {
                        return Some(serde_json::Value::Null);
                    };
                    let value = cx.data_expr(file, &field.value, "a typed damage option")?;
                    if !matches!(value, Expr::Path(_)) {
                        cx.error(
                            "type",
                            file,
                            value.span(),
                            format!("expected a `{registry}::...` value"),
                        );
                        return None;
                    }
                    cx.vanilla_value(module, file, value, registry)
                        .map(serde_json::Value::String)
                };
                let (Some(scaling), Some(effects), Some(death_message_type)) = (
                    option(self, "scaling", "DamageScaling"),
                    option(self, "effects", "DamageEffects"),
                    option(self, "death_message_type", "DeathMessageType"),
                ) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/damage_types/{}", out.damage_types.len()),
                    file,
                    data.name.span,
                ));
                let mut damage_type = sand::component::DamageType::new(location)
                    .message_id(message_id)
                    .exhaustion(exhaustion);
                if let Some(scaling) =
                    serde_json::from_value(scaling).expect("damage scaling option")
                {
                    damage_type = damage_type.scaling(scaling);
                }
                if let Some(effects) =
                    serde_json::from_value(effects).expect("damage effect option")
                {
                    damage_type = damage_type.effects(effects);
                }
                if let Some(death_message_type) =
                    serde_json::from_value(death_message_type).expect("death message option")
                {
                    damage_type = damage_type.death_message_type(death_message_type);
                }
                out.damage_types.push(damage_type);
            }
            DataKind::Loot => {
                let Some(pools) = self.data_loot_pools(module, file, data, &fields) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/loot_tables/{}", out.loot_tables.len()),
                    file,
                    data.name.span,
                ));
                out.loot_tables.push(pc::LootTable {
                    id: location,
                    pools,
                });
            }
            DataKind::Tag => {
                // A missing or unknown type was reported at the declaration.
                let Some(registry) = tag_type else {
                    return;
                };
                let kind = match registry {
                    "Item" => pc::TagKind::Item,
                    "Block" => pc::TagKind::Block,
                    _ => pc::TagKind::EntityType,
                };
                let Some(values_field) = get("values") else {
                    return;
                };
                let DataValue::Array(values, _) = &values_field.value else {
                    self.error(
                        "type",
                        file,
                        values_field.value.span(),
                        "expected a list of values",
                    );
                    return;
                };
                let values: Option<Vec<String>> = values
                    .iter()
                    .map(|v| self.data_tag_value(module, file, v, registry))
                    .collect();
                let replace = get("replace")
                    .map(|f| self.data_bool(file, &f.value))
                    .unwrap_or(Some(false));
                let (Some(values), Some(replace)) = (values, replace) else {
                    return;
                };
                self.pointers.push((
                    module_id,
                    format!("/resource_tags/{}", out.resource_tags.len()),
                    file,
                    data.name.span,
                ));
                out.resource_tags.push(pc::ResourceTag {
                    kind,
                    id: location,
                    values,
                    replace,
                });
            }
        }
    }

    pub(super) fn native_data_id(
        &mut self,
        module: ModuleId,
        file: FileId,
        expr: &Expr,
        kind: DefKind,
    ) -> Option<sand::ResourceLocation> {
        let label = kind.describe();
        if let Expr::Str { value, span, .. } = expr {
            if value.contains(':')
                && let Ok(id) = value.parse()
            {
                return Some(id);
            }
            self.error(
                "id",
                file,
                *span,
                format!("expected a namespaced {label} identity"),
            );
            return None;
        }
        let Expr::Path(path) = expr else {
            self.error(
                "type",
                file,
                expr.span(),
                format!("expected a declared {label}"),
            );
            return None;
        };
        let def = self.expect_path(
            module,
            path,
            &[kind],
            &format!("{} {label}", super::article(label)),
        )?;
        let DefInfo::Data { id, .. } = &self.defs[def.0].info else {
            return None;
        };
        id.parse().ok()
    }

    fn data_weather(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::Weather> {
        let expr = self.data_expr(file, value, "a Weather value")?;
        let value = self.vanilla_value(module, file, expr, "Weather")?;
        let Ok(weather) = serde_json::from_value(serde_json::Value::String(value)) else {
            self.error("type", file, expr.span(), "expected a `Weather::...` value");
            return None;
        };
        Some(weather)
    }

    fn data_probability(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        owner: &str,
    ) -> Option<f64> {
        let chance = self.data_number(module, file, value)?;
        if !(0.0..=1.0).contains(&chance) {
            self.error(
                "range",
                file,
                value.span(),
                format!("{owner} chance must be between zero and one"),
            );
            return None;
        }
        Some(chance)
    }

    fn data_loot_pools(
        &mut self,
        module: ModuleId,
        file: FileId,
        data: &DataItem,
        fields: &BTreeMap<&str, &DataField>,
    ) -> Option<Vec<pc::LootPool>> {
        if let Some(pools) = fields.get("pools") {
            if fields.len() > 1 {
                self.error(
                    "loot",
                    file,
                    pools.span,
                    "use either pools or top-level items and rolls",
                );
                return None;
            }
            let DataValue::Array(values, span) = &pools.value else {
                self.error(
                    "type",
                    file,
                    pools.value.span(),
                    "expected a list of loot pools",
                );
                return None;
            };
            if values.is_empty() {
                self.error("loot", file, *span, "a loot table needs at least one pool");
                return None;
            }
            return values
                .iter()
                .map(|value| {
                    let DataValue::Object(fields, span) = value else {
                        self.error("type", file, value.span(), "expected a loot pool object");
                        return None;
                    };
                    self.data_loot_pool(module, file, fields, *span)
                })
                .collect();
        }
        self.data_loot_pool(module, file, &data.fields, data.name.span)
            .map(|pool| vec![pool])
    }

    fn data_loot_pool(
        &mut self,
        module: ModuleId,
        file: FileId,
        fields: &[DataField],
        span: Span,
    ) -> Option<pc::LootPool> {
        let mut pool = pc::LootPool {
            items: Vec::new(),
            rolls: 1,
            chance: None,
            weather: None,
            predicate: None,
        };
        let mut seen = BTreeSet::new();
        for field in fields {
            if !seen.insert(&field.key.name) {
                self.error(
                    "loot",
                    file,
                    field.key.span,
                    format!("duplicate loot pool field `{}`", field.key.name),
                );
                return None;
            }
            match field.key.name.as_str() {
                "items" => {
                    let DataValue::Array(values, _) = &field.value else {
                        self.error("type", file, field.value.span(), "expected a list of items");
                        return None;
                    };
                    pool.items = values
                        .iter()
                        .map(|item| self.data_loot_item(module, file, item))
                        .collect::<Option<_>>()?;
                }
                "rolls" => pool.rolls = self.data_int(module, file, &field.value, 1, 1000)? as u32,
                "chance" => {
                    pool.chance =
                        Some(self.data_probability(module, file, &field.value, "loot pool")?)
                }
                "weather" => pool.weather = Some(self.data_weather(module, file, &field.value)?),
                "when" => {
                    let expr = self.data_expr(file, &field.value, "a native predicate")?;
                    pool.predicate =
                        Some(self.native_data_id(module, file, expr, DefKind::Predicate)?);
                }
                _ => {
                    self.error(
                        "field",
                        file,
                        field.key.span,
                        format!("unknown loot pool field `{}`", field.key.name),
                    );
                    return None;
                }
            }
        }
        if pool.items.is_empty() {
            self.error("loot", file, span, "a loot table needs at least one item");
            return None;
        }
        Some(pool)
    }

    /// A vanilla item, or `{ item: ..., weight: ..., count: ... }`.
    fn data_loot_item(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::LootItem> {
        let (item, mut weight, mut count) = match value {
            DataValue::Object(entries, span) => {
                let mut item = None;
                let mut weight = Some(1);
                let mut count = Some(1);
                for entry in entries {
                    match entry.key.name.as_str() {
                        "item" => {
                            item = Some(self.data_item_ref(module, file, &entry.value, false)?);
                        }
                        "weight" => {
                            weight = self.data_int(module, file, &entry.value, 1, i32::MAX as i64)
                        }
                        "count" => count = self.data_int(module, file, &entry.value, 1, 99),
                        other => {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "field",
                                    file,
                                    entry.key.span,
                                    format!("a loot item has no field `{other}`"),
                                )
                                .with_help("fields: item, weight, count"),
                            );
                            return None;
                        }
                    }
                }
                if item.is_none() {
                    self.error("field", file, *span, "a loot item needs `item`");
                    return None;
                }
                (item?, weight, count)
            }
            other => (
                self.data_item_ref(module, file, other, false)?,
                Some(1),
                Some(1),
            ),
        };
        Some(pc::LootItem {
            item,
            weight: weight.take()? as u32,
            count: count.take()? as u32,
        })
    }

    /// Index fields by name, reporting unknown, duplicate, and missing ones.
    fn check_fields<'a>(
        &mut self,
        file: FileId,
        data: &'a DataItem,
    ) -> BTreeMap<&'a str, &'a DataField> {
        let keyword = data.kind.keyword();
        let mut fields = BTreeMap::new();
        for field in &data.fields {
            let name = field.key.name.as_str();
            if builtins::data_fields(keyword).all(|doc| doc.name != name) {
                let known: Vec<&str> = builtins::data_fields(keyword).map(|doc| doc.name).collect();
                let best = known
                    .iter()
                    .min_by_key(|candidate| crate::vanilla::distance(name, candidate))
                    .filter(|candidate| crate::vanilla::distance(name, candidate) <= 2);
                let mut diagnostic = Diagnostic::error(
                    "field",
                    file,
                    field.key.span,
                    format!("`{keyword}` has no field `{name}`"),
                );
                diagnostic = match best {
                    Some(best) => diagnostic.with_help(format!("did you mean `{best}`?")),
                    None => diagnostic.with_help(format!("fields: {}", known.join(", "))),
                };
                self.diagnostics.push(diagnostic);
                continue;
            }
            if fields.insert(name, field).is_some() {
                self.error(
                    "field",
                    file,
                    field.key.span,
                    format!("field `{name}` is given more than once"),
                );
            }
        }
        for doc in builtins::data_fields(keyword).filter(|doc| doc.required) {
            if !fields.contains_key(doc.name) {
                self.diagnostics.push(
                    Diagnostic::error(
                        "field",
                        file,
                        data.name.span,
                        format!("`{keyword}` needs `{}`", doc.name),
                    )
                    .with_help(doc.doc),
                );
            }
        }
        fields
    }

    fn data_expr<'a>(
        &mut self,
        file: FileId,
        value: &'a DataValue,
        what: &str,
    ) -> Option<&'a Expr> {
        match value {
            DataValue::Expr(expr) => Some(expr),
            other => {
                self.error("type", file, other.span(), format!("expected {what}"));
                None
            }
        }
    }

    /// A vanilla item or a declared custom item (only where `allow_custom`).
    fn data_item_ref(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        allow_custom: bool,
    ) -> Option<String> {
        let expr = self.data_expr(file, value, "an item such as `Item::Diamond`")?;
        if let Some((def, id)) = self.declared(module, file, expr, DefKind::CustomItem) {
            if !allow_custom {
                self.error(
                    "type",
                    file,
                    expr.span(),
                    format!(
                        "`{}` is a custom item; the base must be a vanilla item",
                        self.defs[def.0].name
                    ),
                );
                return None;
            }
            return Some(id);
        }
        self.vanilla_value(module, file, expr, "Item")
    }

    /// Resolve a path to a declaration of `kind`, recording the reference.
    pub(super) fn declared(
        &mut self,
        module: ModuleId,
        file: FileId,
        expr: &Expr,
        kind: DefKind,
    ) -> Option<(DefId, String)> {
        let Expr::Path(path) = expr else {
            return None;
        };
        let Ok((def, _)) = self.resolve_path(module, path) else {
            return None;
        };
        if self.defs[def.0].kind != kind {
            return None;
        }
        let DefInfo::Data { id, .. } = &self.defs[def.0].info else {
            return None;
        };
        let id = id.clone();
        self.references.push(Reference {
            file,
            span: path.last().span,
            def,
        });
        Some((def, id))
    }

    fn data_smithing_ingredients(
        &mut self,
        module: ModuleId,
        file: FileId,
        template: &DataField,
        base: Option<&DataField>,
        addition: Option<&DataField>,
    ) -> Option<(String, String, String)> {
        let (Some(base), Some(addition)) = (base, addition) else {
            self.error(
                "recipe",
                file,
                template.key.span,
                "a smithing recipe needs `base` and `addition`",
            );
            return None;
        };
        let template = self.data_ingredient(module, file, &template.value);
        let base = self.data_ingredient(module, file, &base.value);
        let addition = self.data_ingredient(module, file, &addition.value);
        Some((template?, base?, addition?))
    }

    fn data_ingredient(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<String> {
        let expr = self.data_expr(file, value, "an ingredient such as `Item::Stick`")?;
        if let Some((def, id)) = self.declared(module, file, expr, DefKind::Tag) {
            if !matches!(
                self.defs[def.0].info,
                DefInfo::Data {
                    tag_type: Some("Item"),
                    ..
                }
            ) {
                self.error(
                    "type",
                    file,
                    expr.span(),
                    "recipe ingredients use `Item` tags",
                );
                return None;
            }
            return Some(format!("#{id}"));
        }
        if let Some((def, _)) = self.declared(module, file, expr, DefKind::CustomItem) {
            let name = self.defs[def.0].name.clone();
            self.diagnostics.push(
                Diagnostic::error("recipe", file, expr.span(), format!("custom item `{name}` cannot be a recipe ingredient"))
                    .with_help("vanilla recipes match ingredients only by item id or tag; use its base item or an item tag"),
            );
            return None;
        }
        self.data_tag_or(module, file, expr, "Item")
    }

    fn data_tag_value(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        registry: &'static str,
    ) -> Option<String> {
        let expr = self.data_expr(file, value, "a value")?;
        if let Some((def, id)) = self.declared(module, file, expr, DefKind::Tag) {
            if !matches!(&self.defs[def.0].info, DefInfo::Data { tag_type: Some(t), .. } if *t == registry)
            {
                self.error(
                    "type",
                    file,
                    expr.span(),
                    format!("expected a `{registry}` tag"),
                );
                return None;
            }
            return Some(format!("#{id}"));
        }
        self.data_tag_or(module, file, expr, registry)
    }

    /// `"#ns:tag"` strings, or a typed vanilla value.
    fn data_tag_or(
        &mut self,
        module: ModuleId,
        file: FileId,
        expr: &Expr,
        registry: &'static str,
    ) -> Option<String> {
        if let Expr::Str { value, span, .. } = expr
            && let Some(tag) = value.strip_prefix('#')
        {
            if tag.parse::<sand::ResourceLocation>().is_err() || !tag.contains(':') {
                self.error(
                    "id",
                    file,
                    *span,
                    format!("`{value}` is not a tag reference such as `\"#minecraft:logs\"`"),
                );
                return None;
            }
            return Some(value.clone());
        }
        self.vanilla_value(module, file, expr, registry)
    }

    fn data_object_fields<'a>(
        &mut self,
        file: FileId,
        value: &'a DataValue,
        kind: &str,
        required: &[&str],
        optional: &[&str],
    ) -> Option<BTreeMap<&'a str, &'a DataValue>> {
        let DataValue::Object(entries, span) = value else {
            self.error(
                "field",
                file,
                value.span(),
                format!("expected fields in braces for `{kind}`"),
            );
            return None;
        };
        let mut fields = BTreeMap::new();
        for field in entries {
            let name = field.key.name.as_str();
            if !required.contains(&name) && !optional.contains(&name) {
                self.error(
                    "field",
                    file,
                    field.key.span,
                    format!("`{kind}` has no field `{name}`"),
                );
            } else if fields.insert(name, &field.value).is_some() {
                self.error(
                    "field",
                    file,
                    field.key.span,
                    format!("duplicate `{kind}` field `{name}`"),
                );
            }
        }
        for name in required {
            if !fields.contains_key(name) {
                self.error("field", file, *span, format!("`{kind}` needs `{name}`"));
            }
        }
        Some(fields)
    }

    fn data_archetype<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<pc::EntityArchetypeDefinition> {
        let entity = self.data_expr(file, &get("entity")?.value, "a non-player entity kind")?;
        let kind = self.vanilla_value(module, file, entity, "Entity")?;
        if kind == "minecraft:player" {
            self.error(
                "archetype",
                file,
                entity.span(),
                "an archetype requires a non-player entity kind",
            );
            return None;
        }
        let mut components = Vec::new();
        if let Some(field) = get("components") {
            let DataValue::Array(entries, _) = &field.value else {
                self.error(
                    "archetype",
                    file,
                    field.value.span(),
                    "expected a list of entity State components",
                );
                return None;
            };
            let mut seen = BTreeSet::new();
            for entry in entries {
                let Some(Expr::Path(path)) = self.data_expr(file, entry, "an entity State name")
                else {
                    self.error(
                        "archetype",
                        file,
                        entry.span(),
                        "expected an entity State name",
                    );
                    return None;
                };
                let state = self.expect_path(module, path, &[DefKind::State], "an entity State")?;
                let DefInfo::State {
                    id,
                    scope: Scope::Entity,
                    ..
                } = &self.defs[state.0].info
                else {
                    self.error(
                        "archetype",
                        file,
                        entry.span(),
                        "archetype components require entity State",
                    );
                    return None;
                };
                if !seen.insert(state) {
                    self.error(
                        "archetype",
                        file,
                        entry.span(),
                        "duplicate archetype component",
                    );
                    return None;
                }
                components.push(id.parse().expect("valid entity State id"));
            }
        }
        let adopt_every = match get("adopt_every") {
            Some(field) => {
                Some(self.data_int(module, file, &field.value, 1, i32::MAX as i64)? as u32)
            }
            None => None,
        };
        let version = match get("version") {
            Some(field) => {
                self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))? as u32
            }
            None => 1,
        };
        let reconcile_every = match get("reconcile_every") {
            Some(field) => {
                Some(self.data_int(module, file, &field.value, 1, i64::from(i32::MAX))? as u32)
            }
            None => None,
        };
        let mut migrations = Vec::new();
        if let Some(field) = get("migrations") {
            let DataValue::Array(steps, _) = &field.value else {
                self.error(
                    "archetype",
                    file,
                    field.value.span(),
                    "expected a list of archetype migration steps",
                );
                return None;
            };
            for step in steps {
                let fields = self.data_object_fields(
                    file,
                    step,
                    "archetype migration",
                    &["from", "to", "action"],
                    &[],
                )?;
                let from =
                    self.data_int(module, file, fields.get("from")?, 1, i64::from(i32::MAX))?
                        as u32;
                let to =
                    self.data_int(module, file, fields.get("to")?, 2, i64::from(i32::MAX))? as u32;
                let action = fields.get("action")?;
                let pc::FunctionReference::Internal { id } =
                    self.data_callback(module, file, action)?
                else {
                    self.error(
                        "archetype",
                        file,
                        action.span(),
                        "a migration requires a function authored in the pack",
                    );
                    return None;
                };
                migrations.push(sand::entity::Migration::new(
                    from,
                    to,
                    sand::resource_ref::FunctionId::custom(id),
                ));
            }
        }
        let bindings = match get("bindings") {
            Some(field) => self.data_archetype_bindings(module, file, &field.value)?,
            None => Vec::new(),
        };
        let mut callback =
            |name| get(name).and_then(|field| self.data_callback(module, file, &field.value));
        Some(pc::EntityArchetypeDefinition {
            id,
            entity: kind.parse().expect("valid entity type"),
            components,
            adopt_every,
            initialize: callback("initialize"),
            cleanup: callback("cleanup"),
            version,
            migrations,
            reconcile_every,
            bindings,
        })
    }

    fn data_archetype_bindings(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<pc::ArchetypeBinding>> {
        use sand::entity::EntityNbtProperty;
        let DataValue::Array(entries, _) = value else {
            self.error(
                "archetype",
                file,
                value.span(),
                "expected an array of native bindings",
            );
            return None;
        };
        entries
            .iter()
            .map(|entry| {
                let fields = self.data_object_fields(
                    file,
                    entry,
                    "archetype binding",
                    &[],
                    &["entity_tag", "when", "native", "attribute", "value", "health", "effect", "seconds", "level", "equipment", "item", "modifier", "operation"],
                )?;
                let safe_fields = |allowed: &[&str]| fields.keys().all(|key| allowed.contains(key));
                match (
                    fields.get("entity_tag"),
                    fields.get("native"),
                    fields.get("attribute"),
                    fields.get("effect"),
                    fields.get("equipment"),
                    fields.get("health"),
                ) {
                    (Some(name), None, None, None, None, None) if safe_fields(&["entity_tag", "when"]) => {
                        let name = self.data_label_name(file, name, "archetype", "entity tag")?;
                        let when = match fields.get("when") {
                            Some(field) => Some(self.data_boolean_state(module, file, field)?),
                            None => None,
                        };
                        Some(pc::ArchetypeBinding::Tag { name, when })
                    }
                    (None, Some(property), None, None, None, None) if safe_fields(&["native", "value"]) => {
                        let expr = self.data_expr(file, property, "a native entity flag name")?;
                        let property = match expr {
                            Expr::Path(path) if path.segments.len() == 1 => {
                                match path.last().name.as_str() {
                                    "glowing" => Some(EntityNbtProperty::Glowing),
                                    "invulnerable" => Some(EntityNbtProperty::Invulnerable),
                                    "no_gravity" => Some(EntityNbtProperty::NoGravity),
                                    "silent" => Some(EntityNbtProperty::Silent),
                                    _ => None,
                                }
                            }
                            _ => None,
                        };
                        let Some(property) = property else {
                            self.error(
                                "archetype",
                                file,
                                expr.span(),
                                "expected glowing, invulnerable, no_gravity, or silent",
                            );
                            return None;
                        };
                        let Some(value) = fields.get("value") else {
                            self.error(
                                "archetype",
                                file,
                                entry.span(),
                                "a native flag binding needs `value`",
                            );
                            return None;
                        };
                        Some(pc::ArchetypeBinding::NativeFlag {
                            property,
                            value: self.data_bool(file, value)?,
                        })
                    }
                    (None, None, Some(attribute), None, None, None) if safe_fields(&["attribute", "value", "modifier", "operation"]) => {
                        let expr = self.data_expr(file, attribute, "an Attribute value")?;
                        let attribute = self.vanilla_value(module, file, expr, "Attribute")?;
                        let Some(value) = fields.get("value") else {
                            self.error("archetype", file, entry.span(), "an attribute binding needs a numeric State field as its `value`");
                            return None;
                        };
                        let value = self.data_archetype_number(module, file, value)?;
                        if let Some(modifier) = fields.get("modifier") {
                            let modifier = self.data_named_resource(file, modifier, "modifier identity")?;
                            let operation = if let Some(operation) = fields.get("operation") {
                                let expr = self.data_expr(file, operation, "an attribute operation")?;
                                let Expr::Path(path) = expr else {
                                    self.error("archetype", file, operation.span(), "expected an attribute operation name");
                                    return None;
                                };
                                if path.segments.len() != 1 {
                                    self.error("archetype", file, operation.span(), "expected an unqualified attribute operation name");
                                    return None;
                                }
                                path.last().name.clone()
                            } else {
                                "add_value".into()
                            };
                            Some(pc::ArchetypeBinding::AttributeModifier { attribute, modifier, operation, value })
                        } else if let Some(operation) = fields.get("operation") {
                            self.error("archetype", file, operation.span(), "an attribute operation needs a named modifier");
                            None
                        } else {
                            Some(pc::ArchetypeBinding::Attribute { attribute, value })
                        }
                    }
                    (None, None, None, None, None, Some(health)) if safe_fields(&["health"]) => {
                        Some(pc::ArchetypeBinding::CurrentHealth {
                            value: self.data_archetype_number(module, file, health)?,
                        })
                    }
                    (None, None, None, Some(effect), None, None) if safe_fields(&["effect", "seconds", "level", "when"]) => {
                        let expr = self.data_expr(file, effect, "an Effect value")?;
                        let effect = self.vanilla_value(module, file, expr, "Effect")?;
                        let seconds = match fields.get("seconds") {
                            Some(value) => self.data_int(module, file, value, 1, 1_000_000)? as u32,
                            None => 10,
                        };
                        let level = match fields.get("level") {
                            Some(value) => self.data_int(module, file, value, 1, 256)?,
                            None => 1,
                        };
                        let when = match fields.get("when") {
                            Some(value) => Some(self.data_boolean_state(module, file, value)?),
                            None => None,
                        };
                        Some(pc::ArchetypeBinding::Effect { effect, seconds, amplifier: (level - 1) as u8, when })
                    }
                    (None, None, None, None, Some(slot), None) if safe_fields(&["equipment", "item", "when"]) => {
                        let expr = self.data_expr(file, slot, "an EquipmentSlot value")?;
                        let id = self.vanilla_value(module, file, expr, "EquipmentSlot")?;
                        let slot = match serde_json::from_value(serde_json::Value::String(id)) {
                            Ok(slot) => slot,
                            Err(_) => {
                                self.error("archetype", file, slot.span(), "expected a supported EquipmentSlot");
                                return None;
                            }
                        };
                        let Some(item) = fields.get("item") else {
                            self.error("archetype", file, entry.span(), "equipment bindings need an `item`");
                            return None;
                        };
                        let expr = self.data_expr(file, item, "an Item value")?;
                        let item = self.vanilla_value(module, file, expr, "Item")?;
                        let when = match fields.get("when") {
                            Some(value) => Some(self.data_boolean_state(module, file, value)?),
                            None => None,
                        };
                        Some(pc::ArchetypeBinding::Equipment { slot, item, when })
                    }
                    _ => {
                        self.error("archetype", file, entry.span(),
                        "expected a tag, native flag, attribute, current health, effect, or equipment binding with its corresponding fields");
                        None
                    }
                }
            })
            .collect()
    }

    fn data_archetype_number(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::ScaledField> {
        if let DataValue::Expr(Expr::Place(place)) = value
            && place.projections.is_empty()
        {
            let (state, field, ty) = self.resolve_place(module, file, place)?;
            let scale = match ty {
                Ty::Number => Some(1.0),
                Ty::Float => Some(1000.0),
                _ => None,
            };
            if let Some(scale) = scale {
                return Some(pc::ScaledField {
                    score: self.field_reference(state, field)?,
                    scale,
                });
            }
        }
        self.error(
            "archetype",
            file,
            value.span(),
            "expected a numeric State field for this binding",
        );
        None
    }

    pub(super) fn collect_roster_roles(&mut self) {
        for index in 0..self.package.modules.len() {
            let module = ModuleId(index);
            let file = self.package.module(module).file;
            for item in self.package.module(module).items.clone() {
                let ItemKind::Data(data) = item.kind else {
                    continue;
                };
                if data.kind != DataKind::Roster {
                    continue;
                }
                let Some(def) = self.def_by_span(module, data.name.span) else {
                    continue;
                };
                let Some(role) = data.fields.iter().find(|field| field.key.name == "role") else {
                    continue;
                };
                let role = &role.value;
                let Some(Expr::Place(place)) =
                    self.data_expr(file, role, "a player State enum field")
                else {
                    self.error(
                        "roster",
                        file,
                        role.span(),
                        "expected a player State enum field",
                    );
                    continue;
                };
                let Some((state, field, ty)) = self.resolve_place(module, file, place) else {
                    continue;
                };
                if let Ty::Enum(enum_id) = ty
                    && matches!(
                        self.defs[enum_id.0].info,
                        DefInfo::Enum { layout: None, .. }
                    )
                    && matches!(
                        self.defs[state.0].info,
                        DefInfo::State {
                            scope: Scope::Player,
                            ..
                        }
                    )
                    && let Some(reference) = self.field_reference(state, field)
                {
                    self.roster_roles.insert(def, (reference, enum_id));
                } else {
                    self.error(
                        "roster",
                        file,
                        role.span(),
                        "expected a fieldless enum field on player State",
                    );
                }
            }
        }
    }

    fn data_roster<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        def: DefId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<pc::RosterDefinition> {
        let (role, enum_id) = self.roster_roles.get(&def)?.clone();
        let member = self.data_player_score(module, file, &get("member")?.value, false)?;
        let capacity = self.data_int(module, file, &get("capacity")?.value, 1, 128)? as u32;
        let DefInfo::Enum { variants, .. } = self.defs[enum_id.0].info.clone() else {
            unreachable!("roster enum checked")
        };
        let roles = variants
            .into_iter()
            .map(|variant| self.eval_def(variant).map(|role| role as i32))
            .collect::<Option<Vec<_>>>()?;
        Some(pc::RosterDefinition {
            id,
            member,
            role,
            roles,
            capacity,
        })
    }

    fn data_encounter<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<pc::EncounterDefinition> {
        let ticks = self.data_int(module, file, &get("ticks")?.value, 1, i32::MAX as i64)? as u32;
        let attacks = &get("attacks")?.value;
        let DataValue::Array(entries, _) = attacks else {
            self.error(
                "encounter",
                file,
                attacks.span(),
                "expected an ordered list of child attacks",
            );
            return None;
        };
        let attacks = entries
            .iter()
            .map(|entry| {
                let fields = self.data_object_fields(
                    file,
                    entry,
                    "encounter attack",
                    &["ticks", "start"],
                    &["when", "stop"],
                )?;
                let ticks =
                    self.data_int(module, file, fields.get("ticks")?, 1, i32::MAX as i64)? as u32;
                let start = self.data_callback(module, file, fields.get("start")?)?;
                let when = match fields.get("when") {
                    Some(value) => Some(self.data_flag(module, file, value)?),
                    None => None,
                };
                let stop = match fields.get("stop") {
                    Some(value) => Some(self.data_callback(module, file, value)?),
                    None => None,
                };
                Some(pc::EncounterAttack {
                    ticks,
                    start,
                    when,
                    stop,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let when = match get("when") {
            Some(field) => Some(self.data_flag(module, file, &field.value)?),
            None => None,
        };
        let stop = match get("stop") {
            Some(field) => Some(self.data_callback(module, file, &field.value)?),
            None => None,
        };
        Some(pc::EncounterDefinition {
            id,
            ticks,
            when,
            attacks,
            stop,
        })
    }

    fn data_checkpoint<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<pc::CheckpointDefinition> {
        let valid = self.data_flag(module, file, &get("valid")?.value)?;
        let fields = &get("fields")?.value;
        let DataValue::Array(pairs, _) = fields else {
            self.error(
                "checkpoint",
                file,
                fields.span(),
                "expected a list of live and saved field pairs",
            );
            return None;
        };
        let fields = pairs
            .iter()
            .map(|pair| {
                let fields = self.data_object_fields(
                    file,
                    pair,
                    "checkpoint score pair",
                    &["live", "saved"],
                    &[],
                )?;
                let live = self.data_player_score(module, file, fields.get("live")?, false)?;
                let saved = self.data_player_score(module, file, fields.get("saved")?, false)?;
                Some(pc::CheckpointFieldPair { live, saved })
            })
            .collect::<Option<Vec<_>>>()?;
        let mut callback = |name| match get(name) {
            Some(field) => self.data_callback(module, file, &field.value).map(Some),
            None => Some(None),
        };
        Some(pc::CheckpointDefinition {
            id,
            valid,
            fields,
            before_restore: callback("before_restore")?,
            after_restore: callback("after_restore")?,
        })
    }

    fn data_flag(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::FieldReference> {
        let expected = "a player State bool";
        let expr = self.data_expr(file, value, expected)?;
        if let Expr::Place(place) = expr {
            let (state, field, ty) = self.resolve_place(module, file, place)?;
            if ty == Ty::Bool
                && matches!(
                    self.defs[state.0].info,
                    DefInfo::State {
                        scope: Scope::Player,
                        ..
                    }
                )
            {
                return self.field_reference(state, field);
            }
        }
        self.error("state", file, value.span(), format!("expected {expected}"));
        None
    }

    fn data_state_cooldown(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::StateCooldown> {
        let fields =
            self.data_object_fields(file, value, "State cooldown", &["timer", "ticks"], &[])?;
        let timer = self.data_player_score(module, file, fields.get("timer")?, true)?;
        let ticks =
            self.data_int(module, file, fields.get("ticks")?, 1, i64::from(i32::MAX))? as u32;
        Some(pc::StateCooldown { timer, ticks })
    }

    fn data_player_score(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        timer: bool,
    ) -> Option<pc::FieldReference> {
        let expected = if timer {
            "a player State timer"
        } else {
            "a non-ticking player State number"
        };
        let expr = self.data_expr(file, value, expected)?;
        let Expr::Place(place) = expr else {
            self.error("state", file, value.span(), format!("expected {expected}"));
            return None;
        };
        let (state, field, ty) = self.resolve_place(module, file, place)?;
        if ty != Ty::Number
            || !matches!(
                self.defs[state.0].info,
                DefInfo::State {
                    scope: Scope::Player,
                    ..
                }
            )
            || !matches!(self.defs[field.0].info, DefInfo::Field { timer: found, .. } if found == timer)
        {
            self.error("state", file, value.span(), format!("expected {expected}"));
            return None;
        }
        self.field_reference(state, field)
    }

    fn data_progress_field(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        objectives: usize,
    ) -> Option<pc::FieldReference> {
        let expr = self.data_expr(file, value, "a player State number")?;
        let Expr::Place(place) = expr else {
            self.error(
                "state",
                file,
                value.span(),
                "expected a player State number",
            );
            return None;
        };
        let (state, field, ty) = self.resolve_place(module, file, place)?;
        if !self.types_agree(file, value.span(), Ty::Number, ty) {
            return None;
        }
        if !matches!(
            self.defs[state.0].info,
            DefInfo::State {
                scope: Scope::Player,
                ..
            }
        ) {
            self.error(
                "state",
                file,
                value.span(),
                "progression requires a player State number",
            );
            return None;
        }
        if let DefInfo::Field {
            default,
            bounds,
            timer,
            ..
        } = self.defs[field.0].info
        {
            if timer || default.unwrap_or(0) != 0 {
                self.error(
                    "state",
                    file,
                    value.span(),
                    "progression requires a non-ticking number with default zero",
                );
                return None;
            }
            if bounds.is_some_and(|(min, max)| min > 0 || max < objectives as i32) {
                self.error(
                    "state",
                    file,
                    value.span(),
                    "progression bounds must include zero through the objective count",
                );
                return None;
            }
        }
        self.field_reference(state, field)
    }

    fn data_progression_objectives(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<pc::ProgressionObjective>> {
        let DataValue::Array(entries, _) = value else {
            self.error(
                "progression",
                file,
                value.span(),
                "expected a list of objectives",
            );
            return None;
        };
        if !(1..=256).contains(&entries.len()) {
            self.error(
                "progression",
                file,
                value.span(),
                "a progression needs between 1 and 256 objectives",
            );
            return None;
        }
        entries
            .iter()
            .map(|entry| {
                let fields =
                    self.data_object_fields(file, entry, "objective", &[], &["when", "reward"])?;
                Some(pc::ProgressionObjective {
                    when: fields
                        .get("when")
                        .and_then(|value| self.data_boolean_state(module, file, value)),
                    reward: fields
                        .get("reward")
                        .and_then(|value| self.data_callback(module, file, value)),
                })
            })
            .collect()
    }

    fn data_progression_branches(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        objectives: usize,
    ) -> Option<Vec<pc::ProgressionBranch>> {
        let DataValue::Array(entries, _) = value else {
            self.error(
                "progression",
                file,
                value.span(),
                "expected a list of forward branches",
            );
            return None;
        };
        if entries.len() > 256 {
            self.error(
                "progression",
                file,
                value.span(),
                "a progression supports at most 256 branches",
            );
            return None;
        }
        entries
            .iter()
            .map(|entry| {
                let fields = self.data_object_fields(
                    file,
                    entry,
                    "progression branch",
                    &["from", "to", "when"],
                    &[],
                )?;
                let from =
                    self.data_int(module, file, fields.get("from")?, 0, objectives as i64 - 1)?;
                let to =
                    self.data_int(module, file, fields.get("to")?, from + 1, objectives as i64)?;
                let when = self.data_boolean_state(module, file, fields.get("when")?)?;
                Some(pc::ProgressionBranch {
                    from: from as u32,
                    to: to as u32,
                    when,
                })
            })
            .collect()
    }

    fn data_menu_choices(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<pc::MenuChoice>> {
        let DataValue::Array(entries, _) = value else {
            self.error(
                "menu",
                file,
                value.span(),
                "expected a list of menu choices",
            );
            return None;
        };
        if !(1..=256).contains(&entries.len()) {
            self.error(
                "menu",
                file,
                value.span(),
                "a menu needs between 1 and 256 choices",
            );
            return None;
        }
        entries
            .iter()
            .map(|choice| {
                let fields = self.data_object_fields(
                    file,
                    choice,
                    "menu choice",
                    &["label"],
                    &["action", "next", "when"],
                )?;
                if !fields.contains_key("action") && !fields.contains_key("next") {
                    self.error(
                        "menu",
                        file,
                        choice.span(),
                        "a menu choice needs an action or destination",
                    );
                    return None;
                }
                Some(pc::MenuChoice {
                    label: self.data_text(module, file, fields.get("label")?)?,
                    action: fields
                        .get("action")
                        .and_then(|value| self.data_callback(module, file, value)),
                    next: fields
                        .get("next")
                        .and_then(|value| self.data_label_name(file, value, "menu", "view")),
                    when: fields
                        .get("when")
                        .and_then(|value| self.data_boolean_state(module, file, value)),
                })
            })
            .collect()
    }

    fn data_menu_views(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<pc::MenuView>> {
        let DataValue::Array(views, _) = value else {
            self.error("menu", file, value.span(), "expected a list of menu views");
            return None;
        };
        views
            .iter()
            .map(|view| {
                let fields = self.data_object_fields(
                    file,
                    view,
                    "menu view",
                    &["name", "title", "choices"],
                    &[],
                )?;
                Some(pc::MenuView {
                    name: self.data_label_name(file, fields.get("name")?, "menu", "view")?,
                    title: self.data_text(module, file, fields.get("title")?)?,
                    choices: self.data_menu_choices(module, file, fields.get("choices")?)?,
                })
            })
            .collect()
    }

    fn data_label_name(
        &mut self,
        file: FileId,
        value: &DataValue,
        kind: &str,
        label: &str,
    ) -> Option<String> {
        let expected = format!("a quoted {kind} {label} name");
        if let Expr::Str { value, .. } = self.data_expr(file, value, &expected)? {
            return Some(value.clone());
        }
        self.error(kind, file, value.span(), format!("expected {expected}"));
        None
    }

    fn data_boolean_state(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::FieldReference> {
        let expr = self.data_expr(file, value, "a boolean State field")?;
        let Expr::Place(place) = expr else {
            self.error(
                "state",
                file,
                value.span(),
                "expected a boolean State field",
            );
            return None;
        };
        let (state, field, ty) = self.resolve_place(module, file, place)?;
        if !self.types_agree(file, value.span(), Ty::Bool, ty) {
            return None;
        }
        self.field_reference(state, field)
    }

    fn data_hud_bossbar(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::HudBossBar> {
        let fields =
            self.data_object_fields(file, value, "HUD boss bar", &["title", "value", "max"], &[])?;
        let title = self.data_text(module, file, fields.get("title")?)?;
        let max = self.data_int(module, file, fields.get("max")?, 1, i64::from(i32::MAX))? as u32;
        let value = self.data_expr(
            file,
            fields.get("value")?,
            "a constant or State number field",
        )?;
        let value = match value {
            Expr::Place(place) => {
                let (state, field, ty) = self.resolve_place(module, file, place)?;
                if !self.types_agree(file, value.span(), Ty::Number, ty) {
                    return None;
                }
                pc::ScoreOperand::Field(self.field_reference(state, field)?)
            }
            _ => pc::ScoreOperand::Value(self.eval_i32(
                module,
                file,
                value,
                Some(Ty::Number),
                None,
            )? as i32),
        };
        Some(pc::HudBossBar { title, value, max })
    }

    fn data_scene_parts(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<pc::ScenePart>> {
        let DataValue::Array(parts, _) = value else {
            self.error(
                "scene",
                file,
                value.span(),
                "expected a list of named display parts",
            );
            return None;
        };
        if !(1..=64).contains(&parts.len()) {
            self.error(
                "scene",
                file,
                value.span(),
                "expected one to 64 display parts",
            );
            return None;
        }
        parts
            .iter()
            .map(|part| {
                let fields = self.data_object_fields(
                    file,
                    part,
                    "scene part",
                    &["name"],
                    &["block", "item", "text", "pose"],
                )?;
                let name = self.data_label_name(file, fields.get("name")?, "scene", "part")?;
                let content = match (fields.get("block"), fields.get("item"), fields.get("text")) {
                    (Some(value), None, None) => {
                        let expr = self.data_expr(file, value, "a block")?;
                        let block = self
                            .vanilla_value(module, file, expr, "Block")?
                            .parse()
                            .ok()?;
                        pc::SceneContent::Block { block }
                    }
                    (None, Some(value), None) => pc::SceneContent::Item {
                        item: self.data_item_ref(module, file, value, true)?,
                    },
                    (None, None, Some(value)) => pc::SceneContent::Text {
                        text: self.data_text(module, file, value)?,
                    },
                    _ => {
                        self.error(
                            "scene",
                            file,
                            part.span(),
                            "a scene part needs exactly one of block, item, or text",
                        );
                        return None;
                    }
                };
                let pose = fields
                    .get("pose")
                    .map(|value| self.data_scene_pose(module, file, value))
                    .unwrap_or_else(|| Some(Default::default()))?;
                Some(pc::ScenePart {
                    name,
                    content,
                    pose,
                })
            })
            .collect()
    }

    fn data_scene_keyframes(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<pc::SceneKeyframe>> {
        let DataValue::Array(frames, _) = value else {
            self.error(
                "scene",
                file,
                value.span(),
                "expected a list of interpolation keyframes",
            );
            return None;
        };
        if frames.len() > 256 {
            self.error(
                "scene",
                file,
                value.span(),
                "a scene supports at most 256 keyframes",
            );
            return None;
        }
        frames
            .iter()
            .map(|frame| {
                let fields = self.data_object_fields(
                    file,
                    frame,
                    "scene keyframe",
                    &["part", "at", "duration", "pose"],
                    &[],
                )?;
                Some(pc::SceneKeyframe {
                    part: self.data_label_name(file, fields.get("part")?, "scene", "part")?,
                    at: self.data_int(module, file, fields.get("at")?, 1, i64::from(i32::MAX))?
                        as u32,
                    duration: self.data_int(
                        module,
                        file,
                        fields.get("duration")?,
                        1,
                        i64::from(i32::MAX),
                    )? as u32,
                    pose: self.data_scene_pose(module, file, fields.get("pose")?)?,
                })
            })
            .collect()
    }

    fn data_scene_pose(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<sand::systems::Transform> {
        let fields = self.data_object_fields(
            file,
            value,
            "scene pose",
            &[],
            &["translation", "scale", "yaw"],
        )?;
        let scalar = |cx: &mut Self, value: &DataValue| {
            let expr = cx.data_expr(file, value, "a constant numeric pose value")?;
            let (number, ty) = cx.eval(module, file, expr, None)?;
            match ty {
                Ty::Number => Some(number as f32),
                Ty::Float => Some(number as f32 / FLOAT_SCALE as f32),
                _ => {
                    cx.error("scene", file, expr.span(), "a pose value must be numeric");
                    None
                }
            }
        };
        let vector = |cx: &mut Self, value: &DataValue| {
            if let DataValue::Array(values, _) = value
                && let [x, y, z] = values.as_slice()
            {
                return Some([scalar(cx, x)?, scalar(cx, y)?, scalar(cx, z)?]);
            }
            cx.error("scene", file, value.span(), "expected a three-axis vector");
            None
        };
        let mut pose = sand::systems::Transform::default();
        if let Some(value) = fields.get("translation") {
            pose = pose.translated(vector(self, value)?);
        }
        if let Some(value) = fields.get("scale") {
            pose = pose.scaled(vector(self, value)?);
        }
        if let Some(value) = fields.get("yaw") {
            pose = pose.yaw(scalar(self, value)?);
        }
        Some(pose)
    }

    fn data_job_step(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<(pc::FunctionReference, pc::FieldReference)> {
        let expr = self.data_expr(file, value, "a job step function name")?;
        let Expr::Path(path) = expr else {
            self.error(
                "job",
                file,
                expr.span(),
                "expected a named job step function",
            );
            return None;
        };
        let def = self.expect_path(module, path, &[DefKind::Function], "a job step function")?;
        let Some(index) = self
            .fn_slots
            .get(&def)
            .and_then(|slots| match slots.params.as_slice() {
                [(field, _, Ty::Number)] if slots.ret.is_none() => Some(field.clone()),
                _ => None,
            })
        else {
            self.error(
                "job",
                file,
                path.span,
                "a job step takes one number and returns no value",
            );
            return None;
        };
        Some((self.function_reference(def)?, self.slot(index)))
    }

    pub(super) fn data_callback(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::FunctionReference> {
        let expr = self.data_expr(file, value, "a callback function name")?;
        let Expr::Path(path) = expr else {
            self.error(
                "type",
                file,
                value.span(),
                "expected a callback function name",
            );
            return None;
        };
        let def = self.expect_path(
            module,
            path,
            &[DefKind::Function, DefKind::ExternFunction],
            "a function",
        )?;
        if self.defs[def.0].kind == DefKind::Function
            && !self
                .fn_slots
                .get(&def)
                .is_some_and(|slots| slots.params.is_empty() && slots.ret.is_none())
        {
            self.error(
                "type",
                file,
                path.span,
                "expected a parameterless function with no return value",
            );
            return None;
        }
        self.function_reference(def)
    }

    fn data_biome_spawners(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<BTreeMap<sand::component::MobCategory, Vec<sand::component::SpawnEntry>>> {
        let DataValue::Object(categories, _) = value else {
            self.error(
                "biome",
                file,
                value.span(),
                "expected spawn categories such as `{ creature: [...] }`",
            );
            return None;
        };
        let mut table = BTreeMap::new();
        for category in categories {
            let Ok(kind) =
                serde_json::from_value(serde_json::Value::String(category.key.name.clone()))
            else {
                self.error(
                    "biome",
                    file,
                    category.key.span,
                    format!("unknown mob spawn category `{}`", category.key.name),
                );
                continue;
            };
            let DataValue::Array(entries, _) = &category.value else {
                self.error(
                    "biome",
                    file,
                    category.value.span(),
                    "expected a list of weighted spawn entries",
                );
                continue;
            };
            let entries = entries
                .iter()
                .map(|entry| {
                    let fields = self.data_object_fields(
                        file,
                        entry,
                        "spawn entry",
                        &["entity"],
                        &["weight", "min_count", "max_count"],
                    )?;
                    let entity = self.data_entity_type(module, file, fields.get("entity")?)?;
                    let mut number = |key, default, min| {
                        fields.get(key).map_or(Some(default), |value| {
                            self.data_int(module, file, value, min, i64::from(i32::MAX))
                        })
                    };
                    let weight = number("weight", 1, 1)?;
                    let min = number("min_count", 1, 1)?;
                    let max = number("max_count", min, min)?;
                    Some(sand::component::SpawnEntry::new(
                        entity,
                        weight as u32,
                        min as u32,
                        max as u32,
                    ))
                })
                .collect::<Option<Vec<_>>>()?;
            if table.insert(kind, entries).is_some() {
                self.error(
                    "biome",
                    file,
                    category.key.span,
                    format!("duplicate mob spawn category `{}`", category.key.name),
                );
            }
        }
        Some(table)
    }

    fn data_biome_spawn_costs(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<BTreeMap<String, sand::component::SpawnCost>> {
        let DataValue::Array(entries, _) = value else {
            self.error(
                "biome",
                file,
                value.span(),
                "expected a list of entity spawn costs",
            );
            return None;
        };
        let mut costs = BTreeMap::new();
        for entry in entries {
            let fields = self.data_object_fields(
                file,
                entry,
                "spawn cost",
                &["entity", "energy_budget", "charge"],
                &[],
            )?;
            let entity = self.data_entity_type(module, file, fields.get("entity")?)?;
            let budget = self.data_number(module, file, fields.get("energy_budget")?)?;
            let charge = self.data_number(module, file, fields.get("charge")?)?;
            if costs
                .insert(
                    entity.to_string(),
                    sand::component::SpawnCost::new(budget, charge),
                )
                .is_some()
            {
                self.error(
                    "biome",
                    file,
                    entry.span(),
                    "duplicate spawn cost for this entity type",
                );
            }
        }
        Some(costs)
    }

    fn data_entity_type(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<sand::registry::EntityTypeId> {
        let expr = self.data_expr(file, value, "an entity type")?;
        self.vanilla_value(module, file, expr, "Entity")?
            .parse::<sand::ResourceLocation>()
            .ok()
            .map(Into::into)
    }

    fn data_biome_number(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<f32> {
        let expr = self.data_expr(file, value, "a constant number")?;
        match self.eval(module, file, expr, None)? {
            (value, Ty::Number) => Some(value as f32),
            (value, Ty::Float) => Some((value as f64 / FLOAT_SCALE as f64) as f32),
            _ => {
                self.error("type", file, expr.span(), "expected a constant number");
                None
            }
        }
    }

    fn data_biome_color(&mut self, file: FileId, value: &DataValue) -> Option<u32> {
        let expr = self.data_expr(file, value, "an RGB color")?;
        if let Expr::Str { value, .. } = expr
            && let Some(hex) = value.strip_prefix('#')
            && hex.len() == 6
            && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return u32::from_str_radix(hex, 16).ok();
        }
        self.error(
            "color",
            file,
            expr.span(),
            "expected an RGB color such as `\"#3f76e4\"`",
        );
        None
    }

    fn data_worldgen_reference(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        kind: DefKind,
    ) -> Option<sand::ResourceLocation> {
        if let DataValue::Expr(expr @ Expr::Path(_)) = value {
            let id = self.declared(module, file, expr, kind).or_else(|| {
                matches!(kind, DefKind::ConfiguredFeature | DefKind::PlacedFeature)
                    .then(|| self.declared(module, file, expr, DefKind::OreFeature))
                    .flatten()
            });
            if let Some((_, id)) = id {
                return Some(id.parse().expect("valid authored resource"));
            }
            self.error(
                "resource",
                file,
                value.span(),
                format!("expected an authored {} name", kind.describe()),
            );
            return None;
        }
        self.data_named_resource(file, value, kind.describe())
    }

    fn data_template_pool<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<pc::TemplatePoolDefinition> {
        let fallback = match get("fallback") {
            Some(field) => self
                .data_worldgen_reference(module, file, &field.value, DefKind::TemplatePool)?
                .into(),
            None => sand::registry::TemplatePoolId::empty(),
        };
        let values = &get("pieces")?.value;
        let DataValue::Array(entries, _) = values else {
            self.error(
                "template pool",
                file,
                values.span(),
                "expected a list of weighted template pieces",
            );
            return None;
        };
        let pieces = entries
            .iter()
            .map(|entry| {
                let fields = self.data_object_fields(
                    file,
                    entry,
                    "template piece",
                    &["template"],
                    &["weight", "processors", "terrain_matching"],
                )?;
                let template = self
                    .data_worldgen_reference(
                        module,
                        file,
                        fields.get("template")?,
                        DefKind::StructureTemplate,
                    )?
                    .into();
                let weight = match fields.get("weight") {
                    Some(value) => self.data_int(module, file, value, 1, 150)? as u32,
                    None => 1,
                };
                let processors = match fields.get("processors") {
                    Some(value) => Some(
                        self.data_named_resource(file, value, "processor list")?
                            .into(),
                    ),
                    None => None,
                };
                let terrain_matching = match fields.get("terrain_matching") {
                    Some(value) => self.data_bool(file, value)?,
                    None => false,
                };
                Some(pc::TemplatePoolPiece {
                    template,
                    weight,
                    processors,
                    terrain_matching,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(pc::TemplatePoolDefinition {
            id,
            fallback,
            pieces,
        })
    }

    fn data_jigsaw_structure<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<pc::JigsawStructure> {
        use sand::component::{BiomeSelector, GenerationStep, TagId};
        let start_pool = self
            .data_worldgen_reference(
                module,
                file,
                &get("start_pool")?.value,
                DefKind::TemplatePool,
            )?
            .into();
        let biomes = &get("biomes")?.value;
        let biomes = if let DataValue::Array(entries, _) = biomes {
            BiomeSelector::Entries(
                entries
                    .iter()
                    .map(|entry| {
                        let expr = self.data_expr(file, entry, "a biome")?;
                        self.vanilla_value(module, file, expr, "Biome")?
                            .parse::<sand::ResourceLocation>()
                            .ok()
                            .map(Into::into)
                    })
                    .collect::<Option<Vec<_>>>()?,
            )
        } else if let DataValue::Expr(Expr::Str { value, .. }) = biomes
            && let Some(tag) = value.strip_prefix('#')
            && tag.contains(':')
            && let Ok(tag) = tag.parse()
        {
            BiomeSelector::Tag(TagId::custom(tag))
        } else {
            self.error(
                "jigsaw structure",
                file,
                biomes.span(),
                "expected a biome list or a quoted biome tag",
            );
            return None;
        };
        let size = match get("size") {
            Some(field) => self.data_int(module, file, &field.value, 1, 20)? as u32,
            None => 1,
        };
        let start_y = match get("start_y") {
            Some(field) => self.data_int(module, file, &field.value, -2032, 2031)? as i32,
            None => 0,
        };
        let surface = match get("surface") {
            Some(field) => self.data_bool(file, &field.value)?,
            None => false,
        };
        let step = match get("step") {
            Some(field) => self.data_worldgen_option(file, &field.value, "generation step")?,
            None => GenerationStep::SurfaceStructures,
        };
        let terrain_adaptation = match get("terrain_adaptation") {
            Some(field) => {
                Some(self.data_worldgen_option(file, &field.value, "terrain adaptation")?)
            }
            None => None,
        };
        Some(pc::JigsawStructure {
            id,
            start_pool,
            biomes,
            size,
            start_y,
            surface,
            step,
            terrain_adaptation,
        })
    }

    fn data_worldgen_option<T: serde::de::DeserializeOwned>(
        &mut self,
        file: FileId,
        value: &DataValue,
        description: &str,
    ) -> Option<T> {
        let expr = self.data_expr(file, value, description)?;
        if let Expr::Path(path) = expr
            && path.segments.len() == 1
            && let Ok(option) =
                serde_json::from_value(serde_json::Value::String(path.last().name.clone()))
        {
            return Some(option);
        }
        self.error(
            "resource",
            file,
            value.span(),
            format!("unknown {description}"),
        );
        None
    }

    fn data_structure_set<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        span: Span,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<sand::component::StructureSet> {
        use sand::component::{
            ExclusionZone, SpreadType, StructureEntry, StructurePlacement, StructureSet,
        };
        let structures = &get("structures")?.value;
        let DataValue::Array(entries, _) = structures else {
            self.error(
                "structure_set",
                file,
                structures.span(),
                "expected a list of weighted structure references",
            );
            return None;
        };
        let structures = entries
            .iter()
            .map(|entry| {
                let fields = self.data_object_fields(
                    file,
                    entry,
                    "structure entry",
                    &["structure"],
                    &["weight"],
                )?;
                let structure = self.data_worldgen_reference(
                    module,
                    file,
                    fields.get("structure")?,
                    DefKind::JigsawStructure,
                )?;
                let weight = match fields.get("weight") {
                    Some(value) => self.data_int(module, file, value, 1, i32::MAX as i64)? as u32,
                    None => 1,
                };
                Some(StructureEntry::new(structure.into(), weight))
            })
            .collect::<Option<Vec<_>>>()?;
        let placement = match (get("random_spread"), get("concentric_rings")) {
            (Some(field), None) => {
                let args = self.data_object_fields(
                    file,
                    &field.value,
                    "random spread",
                    &["spacing", "separation", "salt"],
                    &["frequency", "triangular"],
                )?;
                let spacing = self.data_int(module, file, args.get("spacing")?, 1, 4096)? as u32;
                let separation =
                    self.data_int(module, file, args.get("separation")?, 0, 4095)? as u32;
                let salt =
                    self.data_int(module, file, args.get("salt")?, 0, i32::MAX as i64)? as i32;
                let frequency = match args.get("frequency") {
                    Some(value) => Some(self.data_number(module, file, value)? as f32),
                    None => None,
                };
                let spread_type = match args.get("triangular") {
                    Some(value) if self.data_bool(file, value)? => SpreadType::Triangular,
                    _ => SpreadType::Linear,
                };
                StructurePlacement::RandomSpread {
                    spacing,
                    separation,
                    salt,
                    spread_type,
                    frequency,
                    frequency_reduction_method: None,
                }
            }
            (None, Some(field)) => {
                let args = self.data_object_fields(
                    file,
                    &field.value,
                    "concentric rings",
                    &["distance", "spread", "count", "preferred_biomes"],
                    &[],
                )?;
                let distance = self.data_int(module, file, args.get("distance")?, 1, 1023)? as u32;
                let spread = self.data_int(module, file, args.get("spread")?, 1, 1023)? as u32;
                let count = self.data_int(module, file, args.get("count")?, 1, 4095)? as u32;
                let biomes = *args.get("preferred_biomes")?;
                let DataValue::Array(entries, _) = biomes else {
                    self.error(
                        "structure_set",
                        file,
                        biomes.span(),
                        "expected a list of biome references",
                    );
                    return None;
                };
                let biomes = entries
                    .iter()
                    .map(|value| self.data_tag_value(module, file, value, "Biome"))
                    .collect::<Option<Vec<_>>>()?;
                if biomes.len() > 1 && biomes.iter().any(|biome| biome.starts_with('#')) {
                    self.error(
                        "structure_set",
                        file,
                        field.value.span(),
                        "a preferred biome tag must be the only entry",
                    );
                    return None;
                }
                StructurePlacement::ConcentricRings {
                    distance,
                    spread,
                    count,
                    preferred_biomes: Some(biomes),
                }
            }
            _ => {
                self.error(
                    "structure_set",
                    file,
                    span,
                    "select exactly one of random_spread and concentric_rings",
                );
                return None;
            }
        };
        let mut set = StructureSet::new(id, structures, placement);
        if let Some(field) = get("exclusion") {
            let args = self.data_object_fields(
                file,
                &field.value,
                "exclusion zone",
                &["set", "chunks"],
                &[],
            )?;
            let other_set = self.data_named_resource(file, args.get("set")?, "structure set")?;
            let chunks = self.data_int(module, file, args.get("chunks")?, 1, 16)? as u32;
            set = set.exclusion_zone(ExclusionZone::new(other_set.to_string(), chunks));
        }
        Some(set)
    }

    fn data_named_resource(
        &mut self,
        file: FileId,
        value: &DataValue,
        kind: &str,
    ) -> Option<sand::ResourceLocation> {
        if let DataValue::Expr(Expr::Str { value, .. }) = value
            && value.contains(':')
            && let Ok(id) = value.parse()
        {
            return Some(id);
        }
        self.error(
            "id",
            file,
            value.span(),
            format!("expected a quoted namespaced {kind} id"),
        );
        None
    }

    fn data_vfx(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<pc::VfxCue>> {
        let DataValue::Array(cues, _) = value else {
            self.error(
                "vfx",
                file,
                value.span(),
                "expected an ordered list of particle and sound cues",
            );
            return None;
        };
        if !(1..=64).contains(&cues.len()) {
            self.error(
                "vfx",
                file,
                value.span(),
                "an effect needs between one and 64 cues",
            );
            return None;
        }
        let mut result = Vec::with_capacity(cues.len());
        for cue in cues {
            let DataValue::Object(entries, _) = cue else {
                self.error("vfx", file, cue.span(), "expected a particle or sound cue");
                return None;
            };
            let particle = entries.iter().any(|field| field.key.name == "particle");
            let sound = entries.iter().any(|field| field.key.name == "sound");
            let kind = match (particle, sound) {
                (true, false) => "particle",
                (false, true) => "sound",
                _ => {
                    self.error(
                        "vfx",
                        file,
                        cue.span(),
                        "a cue needs either a particle or a sound",
                    );
                    return None;
                }
            };
            let optional: &[_] = if particle {
                &["points", "spread", "speed", "count", "force"]
            } else {
                &["volume", "pitch"]
            };
            let fields = self.data_object_fields(file, cue, kind, &[kind], optional)?;
            let expr = self.data_expr(file, fields.get(kind)?, kind)?;
            let registry = if particle { "Particle" } else { "Sound" };
            let id = self
                .vanilla_value(module, file, expr, registry)?
                .parse()
                .ok()?;
            let mut number = |name, default| match fields.get(name) {
                Some(value) => self.data_number(module, file, value),
                None => Some(default),
            };
            if sound {
                result.push(pc::VfxCue::Sound {
                    id,
                    volume: number("volume", 1.0)?,
                    pitch: number("pitch", 1.0)?,
                });
                continue;
            }
            let speed = number("speed", 0.0)?;
            let spread = match fields.get("spread") {
                Some(value) => self.data_vfx_point(module, file, value)?,
                None => [0.0; 3],
            };
            let points = match fields.get("points") {
                None => vec![[0.0, 1.0, 0.0]],
                Some(DataValue::Array(points, _)) if (1..=32).contains(&points.len()) => points
                    .iter()
                    .map(|point| self.data_vfx_point(module, file, point))
                    .collect::<Option<_>>()?,
                Some(value) => {
                    self.error(
                        "vfx",
                        file,
                        value.span(),
                        "a particle cue needs between one and 32 points",
                    );
                    return None;
                }
            };
            let force = match fields.get("force") {
                Some(value) => self.data_bool(file, value)?,
                None => false,
            };
            let count = match fields.get("count") {
                Some(value) => self.data_int(module, file, value, 0, 100_000)? as u32,
                None => 1,
            };
            result.push(pc::VfxCue::Particle {
                id,
                points,
                spread,
                speed,
                count,
                force,
            });
        }
        Some(result)
    }

    fn data_vfx_point(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<[f64; 3]> {
        if let DataValue::Array(values, _) = value
            && let [x, y, z] = values.as_slice()
        {
            return Some([
                self.data_number(module, file, x)?,
                self.data_number(module, file, y)?,
                self.data_number(module, file, z)?,
            ]);
        }
        self.error(
            "vfx",
            file,
            value.span(),
            "expected three coordinates as [x, y, z]",
        );
        None
    }

    fn data_configured_feature<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        span: Span,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<sand::component::ConfiguredFeature> {
        use sand::component::{BlockStateProvider, ConfiguredFeature, WeightedBlockState};
        let kinds = [
            "simple_block",
            "weighted_blocks",
            "fill_layer",
            "ore",
            "disk",
            "block_blob",
            "no_op",
        ];
        let fields = kinds.into_iter().filter_map(get).collect::<Vec<_>>();
        let [field] = fields.as_slice() else {
            self.error(
                "feature",
                file,
                span,
                "choose exactly one configured feature kind",
            );
            return None;
        };
        let value = &field.value;
        match field.key.name.as_str() {
            "simple_block" => {
                let fields = self.data_object_fields(
                    file,
                    value,
                    "simple_block",
                    &["block"],
                    &["properties"],
                )?;
                let state = self.data_feature_block_state(
                    module,
                    file,
                    fields.get("block")?,
                    fields.get("properties").copied(),
                )?;
                Some(ConfiguredFeature::simple_block(
                    id,
                    BlockStateProvider::simple(state),
                ))
            }
            "weighted_blocks" => {
                let DataValue::Array(entries, _) = value else {
                    self.error(
                        "feature",
                        file,
                        value.span(),
                        "expected a list of weighted block states",
                    );
                    return None;
                };
                let mut choices = Vec::with_capacity(entries.len());
                for entry in entries {
                    let fields = self.data_object_fields(
                        file,
                        entry,
                        "weighted block",
                        &["block", "weight"],
                        &["properties"],
                    )?;
                    let state = self.data_feature_block_state(
                        module,
                        file,
                        fields.get("block")?,
                        fields.get("properties").copied(),
                    )?;
                    let weight =
                        self.data_int(module, file, fields.get("weight")?, 1, i32::MAX.into())?
                            as u32;
                    choices.push(WeightedBlockState::new(state, weight));
                }
                Some(ConfiguredFeature::simple_block(
                    id,
                    BlockStateProvider::Weighted(choices),
                ))
            }
            "fill_layer" => {
                let fields = self.data_object_fields(
                    file,
                    value,
                    "fill_layer",
                    &["block", "height"],
                    &["properties"],
                )?;
                let state = self.data_feature_block_state(
                    module,
                    file,
                    fields.get("block")?,
                    fields.get("properties").copied(),
                )?;
                let height = self.data_int(module, file, fields.get("height")?, 0, 4064)? as u32;
                Some(ConfiguredFeature::fill_layer(id, state, height))
            }
            "disk" | "block_blob" => {
                let disk = field.key.name == "disk";
                let (block_list, required): (_, &[_]) = if disk {
                    ("replace", &["block", "replace", "radius", "half_height"])
                } else {
                    ("can_place_on", &["block", "can_place_on"])
                };
                let fields = self.data_object_fields(
                    file,
                    value,
                    &field.key.name,
                    required,
                    &["properties"],
                )?;
                let state = self.data_feature_block_state(
                    module,
                    file,
                    fields.get("block")?,
                    fields.get("properties").copied(),
                )?;
                let list = fields.get(block_list)?;
                let DataValue::Array(entries, _) = list else {
                    self.error(
                        "feature",
                        file,
                        list.span(),
                        "expected a nonempty array of blocks",
                    );
                    return None;
                };
                let blocks = entries
                    .iter()
                    .map(|entry| {
                        let expr = self.data_expr(file, entry, "a block")?;
                        Some(
                            self.vanilla_value(module, file, expr, "Block")?
                                .parse::<sand::ResourceLocation>()
                                .ok()?
                                .into(),
                        )
                    })
                    .collect::<Option<Vec<_>>>()?;
                if disk {
                    let radius = self.data_int(module, file, fields.get("radius")?, 0, 8)? as u32;
                    let half_height =
                        self.data_int(module, file, fields.get("half_height")?, 0, 4)? as u32;
                    Some(ConfiguredFeature::disk(
                        id,
                        state,
                        blocks,
                        radius,
                        half_height,
                    ))
                } else {
                    Some(ConfiguredFeature::block_blob(id, state, blocks))
                }
            }
            "ore" => {
                let fields = self.data_object_fields(
                    file,
                    value,
                    "ore",
                    &["size", "targets"],
                    &["discard_exposed"],
                )?;
                let size = self.data_int(module, file, fields.get("size")?, 0, 64)? as u32;
                let config = self.data_ore_config(
                    module,
                    file,
                    size,
                    fields.get("targets")?,
                    fields.get("discard_exposed").copied(),
                )?;
                Some(ConfiguredFeature::ore(id, config))
            }
            "no_op" => {
                if self.data_bool(file, value)? {
                    Some(ConfiguredFeature::no_op(id))
                } else {
                    self.error("feature", file, value.span(), "`no_op` requires true");
                    None
                }
            }
            _ => unreachable!("configured feature fields are selected by kind"),
        }
    }

    fn data_noise_terrain<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<pc::NoiseTerrain> {
        let min_y = self.data_int(module, file, &get("min_y")?.value, -2032, 2031)?;
        let height = self.data_int(module, file, &get("height")?.value, 16, 4064)?;
        let block = self.data_feature_block_state(module, file, &get("block")?.value, None)?;
        let fluid = match get("fluid") {
            Some(field) => Some(self.data_feature_block_state(module, file, &field.value, None)?),
            None => None,
        };
        let sea_level = match get("sea_level") {
            Some(field) => self.data_int(module, file, &field.value, -2032, 2031)?,
            None => 0,
        };
        let density = self.data_density_expr(module, file, &get("density")?.value, 0)?;
        let mut router = BTreeMap::from([("final_density".to_string(), density)]);
        if let Some(field) = get("router") {
            for (name, value) in self.data_object_fields(
                file,
                &field.value,
                "terrain router",
                &[],
                &[
                    "surface_level",
                    "continents",
                    "depth",
                    "erosion",
                    "ridges",
                    "temperature",
                    "vegetation",
                ],
            )? {
                router.insert(
                    name.to_string(),
                    self.data_density_expr(module, file, value, 0)?,
                );
            }
        }
        let surface = if let Some(field) = get("surface") {
            self.data_terrain_surface(module, file, &field.value)?
        } else {
            Vec::new()
        };
        Some(pc::NoiseTerrain {
            id,
            min_y: min_y as i32,
            height: height as i32,
            block,
            fluid,
            sea_level: sea_level as i32,
            router,
            surface,
        })
    }

    fn data_terrain_surface(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<sand::component::TerrainSurface>> {
        let DataValue::Array(entries, _) = value else {
            self.error(
                "terrain",
                file,
                value.span(),
                "expected an ordered list of material overrides",
            );
            return None;
        };
        entries
            .iter()
            .map(|entry| {
                let fields = self.data_object_fields(
                    file,
                    entry,
                    "surface override",
                    &["block"],
                    &[
                        "biome",
                        "min_y",
                        "max_y",
                        "floor_depth",
                        "ceiling_depth",
                        "noise",
                    ],
                )?;
                let block =
                    self.data_feature_block_state(module, file, fields.get("block")?, None)?;
                let biome = if let Some(value) = fields.get("biome") {
                    let expr = self.data_expr(file, value, "a biome")?;
                    Some(
                        self.vanilla_value(module, file, expr, "Biome")?
                            .parse::<sand::ResourceLocation>()
                            .ok()?
                            .into(),
                    )
                } else {
                    None
                };
                let mut bound = |key| match fields.get(key) {
                    Some(value) => self
                        .data_int(module, file, value, -2032, 2031)
                        .map(|y| Some(y as i32)),
                    None => Some(None),
                };
                let min_y = bound("min_y")?;
                let max_y = bound("max_y")?;
                if min_y.zip(max_y).is_some_and(|(min, max)| min > max) {
                    self.error(
                        "terrain",
                        file,
                        entry.span(),
                        "surface min_y must not exceed max_y",
                    );
                    return None;
                }
                let floor_depth = match fields.get("floor_depth") {
                    Some(value) => Some(self.data_int(module, file, value, 0, 4064)? as u16),
                    None => None,
                };
                let ceiling_depth = match fields.get("ceiling_depth") {
                    Some(value) => Some(self.data_int(module, file, value, 0, 4064)? as u16),
                    None => None,
                };
                let noise_threshold = if let Some(value) = fields.get("noise") {
                    let noise = self.data_object_fields(
                        file,
                        value,
                        "surface noise filter",
                        &["source", "min", "max"],
                        &[],
                    )?;
                    let source = self.data_worldgen_reference(
                        module,
                        file,
                        noise.get("source")?,
                        DefKind::Noise,
                    )?;
                    let min = self.data_number(module, file, noise.get("min")?)?;
                    let max = self.data_number(module, file, noise.get("max")?)?;
                    if min > max {
                        self.error(
                            "terrain",
                            file,
                            value.span(),
                            "surface noise min must not exceed max",
                        );
                        return None;
                    }
                    Some((source.into(), min, max))
                } else {
                    None
                };
                Some(sand::component::TerrainSurface {
                    block,
                    biome,
                    min_y,
                    max_y,
                    floor_depth,
                    ceiling_depth,
                    noise_threshold,
                })
            })
            .collect()
    }

    fn data_density_expr(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        depth: usize,
    ) -> Option<sand::component::DensityFunctionExpr> {
        use sand::component::{
            DensityFunctionBinaryOp as Binary, DensityFunctionExpr as ExprNode,
            DensityFunctionUnaryOp as Unary,
        };
        if depth >= 20 {
            self.error(
                "density",
                file,
                value.span(),
                "density expressions may nest at most 20 levels",
            );
            return None;
        }
        let DataValue::Object(fields, _) = value else {
            if matches!(value, DataValue::Expr(Expr::Path(_) | Expr::Str { .. })) {
                let id =
                    self.data_worldgen_reference(module, file, value, DefKind::DensityFunction)?;
                return Some(ExprNode::reference(id.into()));
            }
            return self
                .data_number(module, file, value)
                .map(ExprNode::constant);
        };
        let [field] = fields.as_slice() else {
            self.error(
                "density",
                file,
                value.span(),
                "expected one density operator in braces",
            );
            return None;
        };
        let name = field.key.name.as_str();
        let operand = &field.value;
        let nested = |cx: &mut Self, value| cx.data_density_expr(module, file, value, depth + 1);
        let binary = match name {
            "add" => Some(Binary::Add),
            "mul" => Some(Binary::Mul),
            "min" => Some(Binary::Min),
            "max" => Some(Binary::Max),
            _ => None,
        };
        if let Some(op) = binary {
            if let DataValue::Array(values, _) = operand
                && let [left, right] = values.as_slice()
            {
                return Some(ExprNode::binary(
                    op,
                    nested(self, left)?,
                    nested(self, right)?,
                ));
            }
            self.error(
                "density",
                file,
                operand.span(),
                format!("`{name}` needs two operands in brackets"),
            );
            return None;
        }
        let unary = match name {
            "abs" => Some(Unary::Abs),
            "square" => Some(Unary::Square),
            "cube" => Some(Unary::Cube),
            "half_negative" => Some(Unary::HalfNegative),
            "quarter_negative" => Some(Unary::QuarterNegative),
            "squeeze" => Some(Unary::Squeeze),
            _ => None,
        };
        if let Some(op) = unary {
            return Some(ExprNode::unary(op, nested(self, operand)?));
        }
        let number = |cx: &mut Self, value| cx.data_number(module, file, value);
        match name {
            "sample" => {
                let fields = self.data_object_fields(
                    file,
                    operand,
                    name,
                    &["source", "xz_scale", "y_scale"],
                    &[],
                )?;
                let source = self.data_worldgen_reference(
                    module,
                    file,
                    fields.get("source")?,
                    DefKind::Noise,
                )?;
                Some(ExprNode::noise(
                    source.into(),
                    number(self, fields.get("xz_scale")?)?,
                    number(self, fields.get("y_scale")?)?,
                ))
            }
            "clamp" => {
                let fields =
                    self.data_object_fields(file, operand, name, &["input", "min", "max"], &[])?;
                Some(ExprNode::clamp(
                    nested(self, fields.get("input")?)?,
                    number(self, fields.get("min")?)?,
                    number(self, fields.get("max")?)?,
                ))
            }
            "gradient" => {
                let fields = self.data_object_fields(
                    file,
                    operand,
                    name,
                    &["from_y", "to_y", "from_value", "to_value"],
                    &[],
                )?;
                let from = self.data_int(module, file, fields.get("from_y")?, -4064, 4062)?;
                let to = self.data_int(module, file, fields.get("to_y")?, -4064, 4062)?;
                Some(ExprNode::y_clamped_gradient(
                    from as i32,
                    to as i32,
                    number(self, fields.get("from_value")?)?,
                    number(self, fields.get("to_value")?)?,
                ))
            }
            _ => {
                self.error(
                    "density",
                    file,
                    field.key.span,
                    format!("unknown density operator `{name}`"),
                );
                None
            }
        }
    }

    fn data_placed_feature<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<sand::component::PlacedFeature> {
        let value = &get("feature")?.value;
        let configured =
            self.data_worldgen_reference(module, file, value, DefKind::ConfiguredFeature)?;
        let value = &get("placement")?.value;
        let DataValue::Array(entries, _) = value else {
            self.error(
                "feature",
                file,
                value.span(),
                "expected an ordered list of placement modifiers",
            );
            return None;
        };
        let placement = entries
            .iter()
            .map(|entry| self.data_placement_modifier(module, file, entry))
            .collect::<Option<Vec<_>>>()?;
        Some(sand::component::PlacedFeature::new(id, configured.into()).placement(placement))
    }

    fn data_placement_modifier(
        &mut self,
        module: ModuleId,
        file: FileId,
        entry: &DataValue,
    ) -> Option<sand::component::PlacementModifier> {
        use sand::component::PlacementModifier;
        if let DataValue::Expr(Expr::Path(path)) = entry
            && path.segments.len() == 1
            && path.applications.is_empty()
        {
            match path.last().name.as_str() {
                "in_square" => return Some(PlacementModifier::InSquare),
                "biome_filter" => return Some(PlacementModifier::Biome),
                _ => {}
            }
        }
        if let DataValue::Object(fields, _) = entry
            && let [field] = fields.as_slice()
        {
            let value = &field.value;
            return match field.key.name.as_str() {
                "count" => self
                    .data_int(module, file, value, 0, 4096)
                    .map(|count| PlacementModifier::Count(count as i32)),
                "rarity" => self
                    .data_int(module, file, value, 1, i32::MAX.into())
                    .map(|chance| PlacementModifier::RarityFilter(chance as i32)),
                "surface_water_depth" => self
                    .data_int(module, file, value, i32::MIN.into(), i32::MAX.into())
                    .map(|depth| PlacementModifier::SurfaceWaterDepth(depth as i32)),
                "height" => self
                    .data_placement_height(module, file, value)
                    .map(PlacementModifier::HeightRange),
                "heightmap" => {
                    if let DataValue::Expr(Expr::Path(path)) = value
                        && path.segments.len() == 1
                        && path.applications.is_empty()
                        && let Ok(heightmap) = serde_json::from_value(serde_json::Value::String(
                            path.last().name.clone(),
                        ))
                    {
                        return Some(PlacementModifier::Heightmap(heightmap));
                    }
                    self.error(
                        "feature",
                        file,
                        value.span(),
                        "expected a heightmap such as `world_surface_wg`",
                    );
                    None
                }
                _ => {
                    self.error(
                        "feature",
                        file,
                        field.key.span,
                        "unknown placement modifier",
                    );
                    None
                }
            };
        }
        self.error(
            "feature",
            file,
            entry.span(),
            "expected `in_square`, `biome_filter`, or one named placement modifier",
        );
        None
    }

    fn data_placement_height(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<sand::component::HeightProvider> {
        use sand::component::HeightProvider;
        if let DataValue::Object(fields, _) = value
            && let [field] = fields.as_slice()
            && matches!(field.key.name.as_str(), "uniform" | "trapezoid")
        {
            let trapezoid = field.key.name == "trapezoid";
            let required: &[_] = if trapezoid {
                &["min", "max", "plateau"]
            } else {
                &["min", "max"]
            };
            let fields =
                self.data_object_fields(file, &field.value, &field.key.name, required, &[])?;
            let min_inclusive = self.data_vertical_anchor(module, file, fields.get("min")?)?;
            let max_inclusive = self.data_vertical_anchor(module, file, fields.get("max")?)?;
            return Some(if trapezoid {
                let plateau =
                    self.data_int(module, file, fields.get("plateau")?, 0, i32::MAX.into())? as i32;
                HeightProvider::Trapezoid {
                    min_inclusive,
                    max_inclusive,
                    plateau,
                }
            } else {
                HeightProvider::Uniform {
                    min_inclusive,
                    max_inclusive,
                }
            });
        }
        self.data_vertical_anchor(module, file, value)
            .map(HeightProvider::Constant)
    }

    fn data_vertical_anchor(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<sand::component::VerticalAnchor> {
        use sand::component::VerticalAnchor;
        if let DataValue::Object(fields, _) = value
            && let [field] = fields.as_slice()
        {
            let anchor: Option<fn(i32) -> VerticalAnchor> = match field.key.name.as_str() {
                "absolute" => Some(VerticalAnchor::Absolute),
                "above_bottom" => Some(VerticalAnchor::AboveBottom),
                "below_top" => Some(VerticalAnchor::BelowTop),
                _ => None,
            };
            if let Some(anchor) = anchor {
                return self
                    .data_int(module, file, &field.value, -2032, 2031)
                    .map(|y| anchor(y as i32));
            }
        }
        self.error(
            "feature",
            file,
            value.span(),
            "expected one vertical anchor such as `{ absolute: 32 }`",
        );
        None
    }

    fn data_ore_feature<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<pc::OreFeatureDefinition> {
        let size = self.data_int(module, file, &get("size")?.value, 0, 64)? as u32;
        let count = self.data_int(module, file, &get("count")?.value, 0, 4096)? as i32;
        let min_y = self.data_int(module, file, &get("min_y")?.value, -2032, 2031)? as i32;
        let max_y = self.data_int(module, file, &get("max_y")?.value, -2032, 2031)? as i32;
        if min_y > max_y {
            self.error(
                "ore feature",
                file,
                get("max_y")?.value.span(),
                "maximum placement height must be at least the minimum height",
            );
            return None;
        }
        let config = self.data_ore_config(
            module,
            file,
            size,
            &get("targets")?.value,
            get("discard_exposed").map(|field| &field.value),
        )?;
        Some(pc::OreFeatureDefinition {
            id,
            config,
            count,
            min_y,
            max_y,
        })
    }

    fn data_ore_config(
        &mut self,
        module: ModuleId,
        file: FileId,
        size: u32,
        targets: &DataValue,
        discard_exposed: Option<&DataValue>,
    ) -> Option<sand::component::OreConfig> {
        use sand::component::{OreConfig, OreTarget, RuleTest, TagId};
        let DataValue::Array(entries, _) = targets else {
            self.error(
                "ore feature",
                file,
                targets.span(),
                "expected a list of ore replacements",
            );
            return None;
        };
        if entries.is_empty() {
            self.error(
                "ore feature",
                file,
                targets.span(),
                "an ore feature needs at least one replacement",
            );
            return None;
        }
        let mut replacements = Vec::new();
        for entry in entries {
            let fields = self.data_object_fields(
                file,
                entry,
                "ore target",
                &["replace", "block"],
                &["properties"],
            )?;
            let replace = self.data_tag_value(module, file, fields.get("replace")?, "Block")?;
            let target = if let Some(tag) = replace.strip_prefix('#') {
                RuleTest::TagMatch {
                    tag: TagId::custom(tag.parse().ok()?),
                }
            } else {
                RuleTest::BlockMatch {
                    block: replace.parse().ok()?,
                }
            };
            let state = self.data_feature_block_state(
                module,
                file,
                fields.get("block")?,
                fields.get("properties").copied(),
            )?;
            replacements.push(OreTarget::new(target, state));
        }
        let mut config = OreConfig::new(size, replacements);
        if let Some(value) = discard_exposed {
            let chance = self.data_biome_number(module, file, value)?;
            if !(0.0..=1.0).contains(&chance) {
                self.error(
                    "range",
                    file,
                    value.span(),
                    "discard probability must be between zero and one",
                );
                return None;
            }
            config = config.discard_chance_on_air_exposure(chance);
        }
        Some(config)
    }

    fn data_feature_block_state(
        &mut self,
        module: ModuleId,
        file: FileId,
        block: &DataValue,
        properties: Option<&DataValue>,
    ) -> Option<sand::component::BlockState> {
        use sand::component::BlockState;
        let expr = self.data_expr(file, block, "a native block")?;
        let block = self
            .vanilla_value(module, file, expr, "Block")?
            .parse()
            .ok()?;
        let mut state = BlockState::new(block);
        if let Some(properties) = properties {
            let DataValue::Object(entries, _) = properties else {
                self.error(
                    "block state",
                    file,
                    properties.span(),
                    "expected named block properties",
                );
                return None;
            };
            let mut seen = BTreeSet::new();
            for property in entries {
                let key = &property.key.name;
                if !seen.insert(key) {
                    self.error(
                        "block state",
                        file,
                        property.key.span,
                        format!("duplicate block property `{key}`"),
                    );
                    return None;
                }
                let expr = self.data_expr(file, &property.value, "a block property value")?;
                let value = match expr {
                    Expr::Str { value, .. }
                        if !value.is_empty()
                            && value.bytes().all(|byte| {
                                byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                            }) =>
                    {
                        value.clone()
                    }
                    Expr::Bool(value, _) => value.to_string(),
                    Expr::Int(value, _) => value.to_string(),
                    _ => {
                        self.error(
                            "block state",
                            file,
                            expr.span(),
                            "use a quoted property token, boolean, or whole number",
                        );
                        return None;
                    }
                };
                state = state.property(key, value);
            }
        }
        Some(state)
    }

    fn data_biome_features(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<BTreeMap<sand::component::GenerationStep, Vec<sand::registry::PlacedFeatureId>>>
    {
        let DataValue::Object(groups, _) = value else {
            self.error(
                "biome",
                file,
                value.span(),
                "expected a map of terrain generation steps to lists of placed features",
            );
            return None;
        };
        let mut features = BTreeMap::new();
        for group in groups {
            let Ok(step) =
                serde_json::from_value(serde_json::Value::String(group.key.name.clone()))
            else {
                self.error(
                    "biome",
                    file,
                    group.key.span,
                    format!("unknown terrain generation step `{}`", group.key.name),
                );
                return None;
            };
            let DataValue::Array(entries, _) = &group.value else {
                self.error(
                    "biome",
                    file,
                    group.value.span(),
                    "expected a list of placed feature names or namespaced ids",
                );
                return None;
            };
            let ids = entries
                .iter()
                .map(|value| {
                    self.data_worldgen_reference(module, file, value, DefKind::PlacedFeature)
                        .map(Into::into)
                })
                .collect::<Option<Vec<_>>>()?;
            if features.insert(step, ids).is_some() {
                self.error(
                    "biome",
                    file,
                    group.key.span,
                    format!("duplicate terrain generation step `{}`", group.key.name),
                );
                return None;
            }
        }
        Some(features)
    }

    fn data_dimension_type<'a>(
        &mut self,
        module: ModuleId,
        file: FileId,
        id: sand::ResourceLocation,
        get: impl Fn(&str) -> Option<&'a DataField>,
    ) -> Option<sand::component::DimensionType> {
        use sand::component::{DimensionType, MonsterSpawnLightLevel};

        let mut rules = DimensionType::new(id);
        type BooleanField = (&'static str, fn(DimensionType, bool) -> DimensionType);
        let booleans: &[BooleanField] = &[
            ("has_skylight", DimensionType::has_skylight),
            ("has_ceiling", DimensionType::has_ceiling),
            (
                "has_ender_dragon_fight",
                DimensionType::has_ender_dragon_fight,
            ),
        ];
        for &(name, set) in booleans {
            if let Some(field) = get(name) {
                rules = set(rules, self.data_bool(file, &field.value)?);
            }
        }
        if let Some(field) = get("coordinate_scale") {
            rules = rules.coordinate_scale(self.data_number(module, file, &field.value)?);
        }
        if let Some(field) = get("ambient_light") {
            rules = rules.ambient_light(self.data_number(module, file, &field.value)? as f32);
        }
        if let Some(field) = get("min_y") {
            rules = rules.min_y(self.data_int(module, file, &field.value, -2032, 2031)? as i32);
        }
        if let Some(field) = get("height") {
            let height = self.data_int(module, file, &field.value, 16, 4064)? as u32;
            rules = rules.height(height).logical_height(height);
        }
        if let Some(field) = get("logical_height") {
            rules =
                rules.logical_height(self.data_int(module, file, &field.value, 1, 4064)? as u32);
        }
        if let Some(field) = get("infiniburn") {
            let value = self.data_tag_value(module, file, &field.value, "Block")?;
            if !value.starts_with('#') {
                self.error(
                    "dimension_type",
                    file,
                    field.value.span(),
                    "infiniburn requires a block tag",
                );
                return None;
            }
            rules = rules.infiniburn(value.parse().ok()?);
        }
        if let Some(field) = get("monster_spawn_block_light_limit") {
            rules = rules.monster_spawn_block_light_limit(self.data_int(
                module,
                file,
                &field.value,
                0,
                15,
            )? as u8);
        }
        if let Some(field) = get("monster_spawn_light_level") {
            let level = match &field.value {
                DataValue::Object(..) => {
                    let bounds = self.data_object_fields(
                        file,
                        &field.value,
                        "monster spawn light range",
                        &["min", "max"],
                        &[],
                    )?;
                    let min_inclusive =
                        self.data_int(module, file, bounds.get("min")?, 0, 15)? as u8;
                    let max_inclusive =
                        self.data_int(module, file, bounds.get("max")?, 0, 15)? as u8;
                    MonsterSpawnLightLevel::Uniform {
                        min_inclusive,
                        max_inclusive,
                    }
                }
                _ => MonsterSpawnLightLevel::Constant(self.data_int(
                    module,
                    file,
                    &field.value,
                    0,
                    15,
                )? as u8),
            };
            rules = rules.monster_spawn_light_level(level);
        }
        Some(rules)
    }

    fn data_checkerboard(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        scale: Option<&DataValue>,
    ) -> Option<sand::component::BiomeSource> {
        let DataValue::Array(entries, _) = value else {
            self.error("type", file, value.span(), "expected an array of biomes");
            return None;
        };
        if entries.is_empty() {
            self.error(
                "dimension",
                file,
                value.span(),
                "checkerboard biomes must not be empty",
            );
            return None;
        }
        let biomes = entries
            .iter()
            .map(|entry| {
                let expr = self.data_expr(file, entry, "a biome")?;
                let id = self.vanilla_value(module, file, expr, "Biome")?;
                Some(id.parse::<sand::ResourceLocation>().ok()?.into())
            })
            .collect::<Option<Vec<_>>>()?;
        let scale = match scale {
            Some(value) => self.data_int(module, file, value, 0, 62)? as i32,
            None => 2,
        };
        Some(sand::component::BiomeSource::Checkerboard { biomes, scale })
    }

    fn data_climate_biomes(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<sand::component::BiomeSource> {
        let DataValue::Array(entries, _) = value else {
            self.error(
                "dimension",
                file,
                value.span(),
                "expected an array of climate biomes",
            );
            return None;
        };
        if entries.is_empty() {
            self.error(
                "dimension",
                file,
                value.span(),
                "climate biome list must not be empty",
            );
            return None;
        }
        let entries = entries
            .iter()
            .map(|entry| {
                let fields = self.data_object_fields(
                    file,
                    entry,
                    "climate biome",
                    &["biome"],
                    &[
                        "temperature",
                        "humidity",
                        "continentalness",
                        "erosion",
                        "depth",
                        "weirdness",
                        "offset",
                    ],
                )?;
                let biome = self.data_expr(file, fields.get("biome")?, "a biome")?;
                let biome = self
                    .vanilla_value(module, file, biome, "Biome")?
                    .parse::<sand::ResourceLocation>()
                    .ok()?
                    .into();
                let offset = if let Some(value) = fields.get("offset") {
                    let offset = self.data_biome_number(module, file, value)?;
                    if !(0.0..=1.0).contains(&offset) {
                        self.error(
                            "dimension",
                            file,
                            value.span(),
                            "climate offset must be in 0..=1",
                        );
                        return None;
                    }
                    offset
                } else {
                    0.0
                };
                let mut range = |axis| {
                    let Some(value) = fields.get(axis) else {
                        return Some([-2.0, 2.0]);
                    };
                    let (min, max) = match value {
                        DataValue::Array(values, _) if values.len() == 2 => (
                            self.data_biome_number(module, file, &values[0])?,
                            self.data_biome_number(module, file, &values[1])?,
                        ),
                        DataValue::Expr(_) => {
                            let point = self.data_biome_number(module, file, value)?;
                            (point, point)
                        }
                        _ => {
                            self.error(
                                "dimension",
                                file,
                                value.span(),
                                "expected a climate point or [minimum, maximum]",
                            );
                            return None;
                        }
                    };
                    if !(min >= -2.0 && max <= 2.0 && min <= max) {
                        self.error(
                            "dimension",
                            file,
                            value.span(),
                            "climate ranges must be ordered endpoints in -2..=2",
                        );
                        return None;
                    }
                    Some([min, max])
                };
                Some(sand::component::ClimateBiome {
                    biome,
                    temperature: range("temperature")?,
                    humidity: range("humidity")?,
                    continentalness: range("continentalness")?,
                    erosion: range("erosion")?,
                    depth: range("depth")?,
                    weirdness: range("weirdness")?,
                    offset,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(sand::component::BiomeSource::Climate(entries))
    }

    fn data_flat_layers(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<sand::component::FlatLayer>> {
        let DataValue::Array(entries, _) = value else {
            self.error(
                "dimension",
                file,
                value.span(),
                "expected a list of terrain layers",
            );
            return None;
        };
        entries
            .iter()
            .map(|entry| {
                let fields =
                    self.data_object_fields(file, entry, "flat layer", &["block", "height"], &[])?;
                let block = self.data_expr(file, fields.get("block")?, "a block")?;
                let block = self
                    .vanilla_value(module, file, block, "Block")?
                    .parse::<sand::ResourceLocation>()
                    .ok()?;
                let height =
                    self.data_int(module, file, fields.get("height")?, 1, i64::from(u32::MAX))?;
                Some(sand::component::FlatLayer::new(block, height as u32))
            })
            .collect()
    }

    fn data_interaction_criterion(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::AdvancementCriterion> {
        let fields =
            self.data_object_fields(file, value, "entity interaction", &["entity"], &["item"])?;
        let entity = self.data_expr(file, fields.get("entity")?, "an Entity value")?;
        let entity = self.vanilla_value(module, file, entity, "Entity")?;
        let item = match fields.get("item") {
            Some(value) => Some(self.data_item_ref(module, file, value, false)?),
            None => None,
        };
        Some(pc::AdvancementCriterion::InteractEntity { entity, item })
    }

    fn data_advancement_criteria(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<BTreeMap<String, pc::AdvancementCriterion>> {
        let DataValue::Object(entries, span) = value else {
            self.error(
                "advancement",
                file,
                value.span(),
                "expected a map of named advancement criteria",
            );
            return None;
        };
        if entries.is_empty() {
            self.error(
                "advancement",
                file,
                *span,
                "an advancement needs at least one criterion",
            );
            return None;
        }
        let mut criteria = BTreeMap::new();
        for field in entries {
            let DataValue::Object(triggers, _) = &field.value else {
                self.error(
                    "advancement",
                    file,
                    field.value.span(),
                    "expected one typed trigger in braces",
                );
                continue;
            };
            let [trigger] = triggers.as_slice() else {
                self.error(
                    "advancement",
                    file,
                    field.value.span(),
                    "an advancement criterion has exactly one trigger",
                );
                continue;
            };
            let criterion = match trigger.key.name.as_str() {
                "inventory_item" => self
                    .data_item_ref(module, file, &trigger.value, false)
                    .map(|item| pc::AdvancementCriterion::InventoryItem { item }),
                "consume_item" => self
                    .data_item_ref(module, file, &trigger.value, false)
                    .map(|item| pc::AdvancementCriterion::ConsumeItem { item }),
                "interact_entity" => self.data_interaction_criterion(module, file, &trigger.value),
                "tame_entity" => self
                    .data_expr(file, &trigger.value, "an Entity value")
                    .and_then(|expr| self.vanilla_value(module, file, expr, "Entity"))
                    .map(|entity| pc::AdvancementCriterion::TameEntity { entity }),
                "use_totem" => self
                    .data_item_ref(module, file, &trigger.value, false)
                    .map(|item| pc::AdvancementCriterion::UseTotem { item }),
                "arrive_dimension" => self
                    .data_expr(file, &trigger.value, "a dimension")
                    .and_then(|expr| self.vanilla_value(module, file, expr, "Dimension"))
                    .and_then(|id| id.parse().ok())
                    .map(|dimension| pc::AdvancementCriterion::ArriveDimension { dimension }),
                "place_block" => self
                    .data_expr(file, &trigger.value, "a Block value")
                    .and_then(|expr| self.vanilla_value(module, file, expr, "Block"))
                    .map(|block| pc::AdvancementCriterion::PlaceBlock { block }),
                "kill_entity" => self
                    .data_expr(file, &trigger.value, "an Entity value")
                    .and_then(|expr| self.vanilla_value(module, file, expr, "Entity"))
                    .map(|entity| pc::AdvancementCriterion::KillEntity { entity }),
                _ => {
                    self.error(
                        "advancement",
                        file,
                        trigger.key.span,
                        "expected inventory_item, consume_item, place_block, kill_entity, interact_entity, tame_entity, use_totem, or arrive_dimension",
                    );
                    None
                }
            };
            if let Some(criterion) = criterion
                && criteria.insert(field.key.name.clone(), criterion).is_some()
            {
                self.error(
                    "advancement",
                    file,
                    field.key.span,
                    format!("duplicate criterion `{}`", field.key.name),
                );
            }
        }
        Some(criteria)
    }

    fn data_advancement_display(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::AdvancementDisplay> {
        let fields = self.data_object_fields(
            file,
            value,
            "display",
            &["icon", "title", "description"],
            &["background"],
        )?;
        let icon = self.data_item_ref(module, file, fields.get("icon")?, false)?;
        let title = self.data_text(module, file, fields.get("title")?)?;
        let description = self.data_text(module, file, fields.get("description")?)?;
        let background = match fields.get("background") {
            Some(background) => {
                let id = match background {
                    DataValue::Expr(Expr::Str { value, .. }) => value.parse().ok(),
                    _ => None,
                };
                let Some(id) = id else {
                    self.error(
                        "advancement",
                        file,
                        background.span(),
                        "expected a quoted namespaced background texture id",
                    );
                    return None;
                };
                Some(id)
            }
            None => None,
        };
        Some(pc::AdvancementDisplay {
            icon,
            title,
            description,
            background,
        })
    }

    fn data_book(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<pc::WrittenBookContent> {
        let fields =
            self.data_object_fields(file, value, "book", &["title", "author", "pages"], &[])?;
        let plain = |this: &mut Self, key: &str| match fields.get(key)? {
            DataValue::Expr(Expr::Str { value, .. }) => Some(value.clone()),
            other => {
                this.error(
                    "book",
                    file,
                    other.span(),
                    format!("book {key} must be a quoted string"),
                );
                None
            }
        };
        let title = plain(self, "title")?;
        let author = plain(self, "author")?;
        let DataValue::Array(pages, _) = fields.get("pages")? else {
            self.error(
                "book",
                file,
                fields["pages"].span(),
                "book pages must be a list of text values",
            );
            return None;
        };
        let count = pages.len();
        let pages = pages
            .iter()
            .map(|page| self.data_static_text(module, file, page, Some(count)))
            .collect::<Option<Vec<_>>>()?;
        Some(pc::WrittenBookContent {
            title,
            author,
            pages,
        })
    }

    fn data_text(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<Vec<pc::TextPart>> {
        self.data_static_text(module, file, value, None)
    }

    fn data_static_text(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        book_pages: Option<usize>,
    ) -> Option<Vec<pc::TextPart>> {
        let expr = self.data_expr(file, value, "text in quotes")?.clone();
        let span = expr.span();
        let mut body = BodyCx::new(module, file, false);
        let arg = Arg {
            name: None,
            value: ArgValue::Expr(expr),
            span,
        };
        let parts =
            self.presentation_text(&mut body, &arg, None, book_pages.is_some(), book_pages, 0)?;
        self.diagnostics.append(&mut body.pending);
        if parts.iter().any(|part| !part.is_static()) || body.player_use.is_some() {
            self.diagnostics.push(
                Diagnostic::error(
                    "text",
                    file,
                    span,
                    "resource text cannot read runtime values",
                )
                .with_help(
                    "use literals, styles or translations with fixed arguments; scores and `{player}` are not available",
                ),
            );
            return None;
        }
        Some(parts)
    }

    fn data_bool(&mut self, file: FileId, value: &DataValue) -> Option<bool> {
        match value {
            DataValue::Expr(Expr::Bool(b, _)) => Some(*b),
            other => {
                self.error("type", file, other.span(), "expected `true` or `false`");
                None
            }
        }
    }

    fn data_int(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
        min: i64,
        max: i64,
    ) -> Option<i64> {
        let expr = self.data_expr(file, value, "an integer")?;
        let v = self.eval_i32(module, file, expr, Some(Ty::Number), None)?;
        if v < min || v > max {
            self.error(
                "range",
                file,
                expr.span(),
                format!("expected a value from {min} to {max}, found {v}"),
            );
            return None;
        }
        Some(v)
    }

    fn data_number(&mut self, module: ModuleId, file: FileId, value: &DataValue) -> Option<f64> {
        let expr = self.data_expr(file, value, "a number")?;
        match expr {
            Expr::Float(v, _) => Some(*v),
            Expr::Neg(inner, _) if let Expr::Float(v, _) = inner.as_ref() => Some(-*v),
            other => self
                .eval_i32(module, file, other, Some(Ty::Number), None)
                .map(|v| v as f64),
        }
    }

    fn data_pattern(&mut self, file: FileId, value: &DataValue) -> Option<Vec<String>> {
        let DataValue::Array(rows, span) = value else {
            self.error(
                "type",
                file,
                value.span(),
                "expected rows such as `[\"AAA\", \" B \"]`",
            );
            return None;
        };
        let mut pattern = Vec::new();
        for row in rows {
            match row {
                DataValue::Expr(Expr::Str { value, .. }) => pattern.push(value.clone()),
                other => {
                    self.error("type", file, other.span(), "pattern rows are strings");
                    return None;
                }
            }
        }
        let width = pattern.first().map(|r| r.chars().count()).unwrap_or(0);
        if pattern.is_empty()
            || pattern.len() > 3
            || width == 0
            || width > 3
            || pattern.iter().any(|r| r.chars().count() != width)
        {
            self.diagnostics.push(
                Diagnostic::error(
                    "recipe",
                    file,
                    *span,
                    "a pattern has one to three rows of the same width, at most three wide",
                )
                .with_help("spaces are empty slots: `[\" D \", \" D \", \" S \"]`"),
            );
            return None;
        }
        Some(pattern)
    }

    fn data_enchantments(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<BTreeMap<String, u32>> {
        let mut out = BTreeMap::new();
        match value {
            DataValue::Array(entries, _) => {
                for entry in entries {
                    let (id, level, span) = self.data_enchantment_entry(module, file, entry)?;
                    if out.insert(id.clone(), level).is_some() {
                        self.error(
                            "duplicate",
                            file,
                            span,
                            format!("enchantment `{id}` is listed twice"),
                        );
                        return None;
                    }
                }
            }
            DataValue::Object(entries, _) => {
                let target = self
                    .pack
                    .as_ref()
                    .map_or(sand_version::LATEST_KNOWN, |pack| &pack.minecraft)
                    .to_owned();
                for entry in entries {
                    let id = &entry.key.name;
                    if !id.contains(':') || id.parse::<sand::ResourceLocation>().is_err() {
                        self.error(
                            "id",
                            file,
                            entry.key.span,
                            format!("invalid enchantment identity `{id}`"),
                        );
                        return None;
                    }
                    if id.starts_with("minecraft:")
                        && sand_version::registry::contains(&target, "minecraft:enchantment", id)
                            == Some(false)
                    {
                        self.error(
                            "id",
                            file,
                            entry.key.span,
                            format!("no enchantment `{id}` in Minecraft {target}"),
                        );
                        return None;
                    }
                    let level = self.data_int(module, file, &entry.value, 1, 255)?;
                    if out.insert(id.clone(), level as u32).is_some() {
                        self.error(
                            "duplicate",
                            file,
                            entry.key.span,
                            format!("enchantment `{id}` is listed twice"),
                        );
                        return None;
                    }
                }
            }
            _ => {
                self.error("type", file, value.span(), "expected a list of `{ enchantment: Enchantment::Sharpness, level: 5 }` entries");
                return None;
            }
        }
        Some(out)
    }

    fn data_enchantment_entry(
        &mut self,
        module: ModuleId,
        file: FileId,
        value: &DataValue,
    ) -> Option<(String, u32, Span)> {
        let DataValue::Object(fields, span) = value else {
            self.error(
                "type",
                file,
                value.span(),
                "expected an enchantment and level pair",
            );
            return None;
        };
        let mut enchantment = None;
        let mut level = None;
        for field in fields {
            match field.key.name.as_str() {
                "enchantment" if enchantment.is_none() => {
                    let expr = self.data_expr(file, &field.value, "a typed enchantment")?;
                    enchantment = Some(self.vanilla_value(module, file, expr, "Enchantment")?);
                }
                "level" if level.is_none() => {
                    level = Some(self.data_int(module, file, &field.value, 1, 255)? as u32);
                }
                "enchantment" | "level" => {
                    self.error(
                        "duplicate",
                        file,
                        field.key.span,
                        format!("duplicate enchantment entry field `{}`", field.key.name),
                    );
                    return None;
                }
                _ => {
                    self.error(
                        "field",
                        file,
                        field.key.span,
                        "an enchantment entry has only enchantment and level fields",
                    );
                    return None;
                }
            }
        }
        let (Some(id), Some(level)) = (enchantment, level) else {
            self.error(
                "field",
                file,
                *span,
                "an enchantment entry needs both enchantment and level",
            );
            return None;
        };
        Some((id, level, *span))
    }
}
