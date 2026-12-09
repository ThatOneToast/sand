//! Noise settings builder for `data/<namespace>/worldgen/noise_settings/<id>.json`.
//!
//! Noise settings are complex; this builder stores most sub-fields as raw JSON
//! so users can supply the exact structure required, while providing typed
//! helpers for the most commonly adjusted top-level fields.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use crate::component::{ComponentContent, DatapackComponent};
use crate::error::Result as SandResult;
use crate::resource_location::ResourceLocation;
use crate::validation;
use crate::worldgen::DensityFunctionExpr;
use crate::{BiomeId, BlockId, BlockState, NoiseId};

const KIND: &str = "worldgen/noise_settings";

/// Minimum documented sea level, mirroring the world-height floor used by
/// `dimension_type`'s `min_y` validation (`-2032..=2031`).
const MIN_SEA_LEVEL: i32 = -2032;
/// Maximum documented sea level, mirroring the world-height ceiling used by
/// `dimension_type`'s `min_y` validation (`-2032..=2031`).
const MAX_SEA_LEVEL: i32 = 2031;

/// A noise settings definition (`data/<namespace>/worldgen/noise_settings/<id>.json`).
///
/// Controls chunk generation noise: sea level, bedrock placement, ore veins, etc.
/// The underlying format is very complex so most fields are accepted as raw JSON.
pub struct NoiseSettings {
    location: ResourceLocation,
    /// Sea level in blocks (default: 63).
    sea_level: i32,
    /// Whether to disable mob generation during chunk generation.
    disable_mob_generation: bool,
    /// Whether to place aquifers.
    aquifers_enabled: bool,
    /// Whether to generate ore veins.
    ore_veins_enabled: bool,
    /// Whether to use legacy random source.
    legacy_random_source: bool,
    /// Default block (raw JSON, e.g. `{"Name":"minecraft:stone"}`).
    default_block: Value,
    /// Default fluid (raw JSON, e.g. `{"Name":"minecraft:water","Properties":{"level":"0"}}`).
    default_fluid: Value,
    /// Noise router (raw JSON — highly complex).
    noise_router: Option<Value>,
    /// Spawn target list (raw JSON array).
    spawn_target: Option<Value>,
    /// Surface rules (raw JSON).
    surface_rule: Option<Value>,
    terrain: Option<TerrainShape>,
}

/// An ordered material override selected by biome and absolute height.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[sand_macros::api(
    registry = sand_api_contract,
    path = "sand::component::TerrainSurface",
    module = "sand::component",
    summary = "Chooses a terrain material where its optional biome, height, depth, and noise filters match.",
    context = "Earlier rules take priority. Omitted filters match every sample.",
    minecraft = "Emits a conditional entry in the target's native material or surface rule.",
    use_when = ["Changing the surface material by biome or height"],
    avoid_when = ["Using the default terrain block everywhere"],
    example = "use sand::component::TerrainSurface;",
    fields(block = "Replacement terrain material.", biome = "Optional biome filter.", min_y = "Optional inclusive minimum absolute Y.", max_y = "Optional inclusive maximum absolute Y.", floor_depth = "Optional inclusive depth beneath a solid floor surface.", ceiling_depth = "Optional inclusive depth above the underside of a solid ceiling.", noise_threshold = "Optional 2D noise identity and inclusive minimum and maximum sample values."),
)]
pub struct TerrainSurface {
    /// Replacement terrain material.
    pub block: BlockState,
    /// Optional biome identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub biome: Option<BiomeId>,
    /// Inclusive minimum absolute Y.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_y: Option<i32>,
    /// Inclusive maximum absolute Y.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_y: Option<i32>,
    /// Inclusive depth beneath a solid floor surface. Zero selects the floor block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor_depth: Option<u16>,
    /// Inclusive depth above the underside of a solid ceiling. Zero selects the ceiling block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceiling_depth: Option<u16>,
    /// Two-dimensional noise identity and inclusive minimum and maximum sample values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<(String, f64, f64)>")]
    pub noise_threshold: Option<(NoiseId, f64, f64)>,
}

impl TerrainSurface {
    fn to_json(&self, modern: bool) -> Value {
        let mut rule =
            json!({"type": "minecraft:block", "result_state": self.block.to_feature_json(modern)});
        let when = |condition, rule| json!({"type": "minecraft:condition", "if_true": condition, "then_run": rule});
        let y_at_least = |y| {
            json!({
                "type": "minecraft:y_above", "anchor": {"absolute": y},
                "add_stone_depth": false, "surface_depth_multiplier": 0,
            })
        };
        if let Some(max) = self.max_y.filter(|&max| max < MAX_SEA_LEVEL) {
            rule = when(
                json!({"type": "minecraft:not", "invert": y_at_least(max + 1)}),
                rule,
            );
        }
        if let Some(min) = self.min_y {
            rule = when(y_at_least(min), rule);
        }
        if let Some(biome) = &self.biome {
            rule = when(
                json!({"type": "minecraft:biome", "biome_is": biome.to_string()}),
                rule,
            );
        }
        for (surface_type, depth) in [("floor", self.floor_depth), ("ceiling", self.ceiling_depth)]
        {
            if let Some(offset) = depth {
                rule = when(
                    json!({
                        "type": "minecraft:stone_depth", "offset": offset,
                        "add_surface_depth": false, "secondary_depth_range": 0,
                        "surface_type": surface_type,
                    }),
                    rule,
                );
            }
        }
        if let Some((noise, min, max)) = &self.noise_threshold {
            rule = when(
                json!({
                    "type": "minecraft:noise_threshold", "noise": noise.to_string(),
                    "min_threshold": min, "max_threshold": max,
                }),
                rule,
            );
        }
        rule
    }
}

struct TerrainShape {
    min_y: i32,
    height: i32,
    block: BlockState,
    fluid: BlockState,
    router: BTreeMap<String, DensityFunctionExpr>,
    surface: Vec<TerrainSurface>,
}

const ROUTER_CHANNELS: &[&str] = &[
    "final_density",
    "surface_level",
    "continents",
    "depth",
    "erosion",
    "ridges",
    "temperature",
    "vegetation",
];

const LEGACY_ROUTER_CHANNELS: &[&str] = &[
    "barrier",
    "fluid_level_floodedness",
    "fluid_level_spread",
    "lava",
    "vein_gap",
    "vein_ridged",
    "vein_toggle",
];

impl TerrainShape {
    fn to_json(&self, settings: &NoiseSettings, modern: bool) -> Value {
        let block = self.block.to_feature_json(modern);
        let fallback = json!({"type": "minecraft:block", "result_state": block});
        let rule = if self.surface.is_empty() {
            fallback
        } else {
            let sequence = self
                .surface
                .iter()
                .map(|surface| surface.to_json(modern))
                .chain(std::iter::once(fallback))
                .collect::<Vec<_>>();
            json!({"type": "minecraft:sequence", "sequence": sequence})
        };
        let mut router = serde_json::Map::new();
        for &name in ROUTER_CHANNELS {
            let key = match (name, modern) {
                ("surface_level", true) => "chunk_surface_level",
                ("surface_level", false) => "preliminary_surface_level",
                _ => name,
            };
            let expression = self
                .router
                .get(name)
                .map_or_else(|| json!(0.0), |expr| expr.to_json_for(modern));
            router.insert(key.into(), expression);
        }
        let mut value = json!({
            "default_block": block,
            "default_fluid": self.fluid.to_feature_json(modern),
            "noise": {"min_y": self.min_y, "height": self.height},
            "sea_level": settings.sea_level,
            "legacy_random_source": settings.legacy_random_source,
            "disable_mob_generation": settings.disable_mob_generation,
            "spawn_target": [],
        });
        if modern {
            value["material_rule"] = rule;
        } else {
            for &name in LEGACY_ROUTER_CHANNELS {
                router.insert(name.into(), json!(0.0));
            }
            value["noise"]["size_horizontal"] = json!(1);
            value["noise"]["size_vertical"] = json!(2);
            value["aquifers_enabled"] = json!(false);
            value["ore_veins_enabled"] = json!(false);
            value["surface_rule"] = rule;
        }
        value["noise_router"] = Value::Object(router);
        value
    }
}

impl NoiseSettings {
    /// Creates a new noise settings builder with sensible overworld-like defaults.
    pub fn new(location: ResourceLocation) -> Self {
        Self {
            location,
            sea_level: 63,
            disable_mob_generation: false,
            aquifers_enabled: true,
            ore_veins_enabled: true,
            legacy_random_source: false,
            default_block: serde_json::json!({"Name": "minecraft:stone"}),
            default_fluid: serde_json::json!({"Name": "minecraft:water", "Properties": {"level": "0"}}),
            noise_router: None,
            spawn_target: None,
            surface_rule: None,
            terrain: None,
        }
    }

    /// Constructs typed density terrain with an optional sea fluid.
    #[doc(hidden)]
    pub fn density_terrain(
        location: ResourceLocation,
        min_y: i32,
        height: i32,
        block: BlockState,
        fluid: Option<BlockState>,
        sea_level: i32,
        router: BTreeMap<String, DensityFunctionExpr>,
    ) -> Self {
        let mut settings = Self::new(location).sea_level(sea_level);
        settings.terrain = Some(TerrainShape {
            min_y,
            height,
            block,
            fluid: fluid.unwrap_or_else(|| BlockState::new(BlockId::minecraft("air").unwrap())),
            router,
            surface: Vec::new(),
        });
        settings
    }

    /// Attach typed surface rules to density terrain.
    #[doc(hidden)]
    pub fn terrain_surface(mut self, surface: Vec<TerrainSurface>) -> Self {
        self.terrain
            .as_mut()
            .expect("density terrain settings")
            .surface = surface;
        self
    }

    /// Sets the sea level in blocks.
    pub fn sea_level(mut self, level: i32) -> Self {
        self.sea_level = level;
        self
    }

    /// Sets whether mob generation is disabled during world gen.
    pub fn disable_mob_generation(mut self, v: bool) -> Self {
        self.disable_mob_generation = v;
        self
    }

    /// Sets whether aquifers are enabled.
    pub fn aquifers_enabled(mut self, v: bool) -> Self {
        self.aquifers_enabled = v;
        self
    }

    /// Sets whether ore veins are enabled.
    pub fn ore_veins_enabled(mut self, v: bool) -> Self {
        self.ore_veins_enabled = v;
        self
    }

    /// Sets whether to use the legacy random source.
    pub fn legacy_random_source(mut self, v: bool) -> Self {
        self.legacy_random_source = v;
        self
    }

    /// Sets the default block as raw JSON.
    pub fn default_block(mut self, block: Value) -> Self {
        self.default_block = block;
        self
    }

    /// Sets the default fluid as raw JSON.
    pub fn default_fluid(mut self, fluid: Value) -> Self {
        self.default_fluid = fluid;
        self
    }

    /// Sets the noise router as raw JSON.
    pub fn noise_router(mut self, router: Value) -> Self {
        self.noise_router = Some(router);
        self
    }

    /// Sets the spawn target list as raw JSON.
    pub fn spawn_target(mut self, target: Value) -> Self {
        self.spawn_target = Some(target);
        self
    }

    /// Sets the surface rules as raw JSON.
    pub fn surface_rule(mut self, rule: Value) -> Self {
        self.surface_rule = Some(rule);
        self
    }
}

impl DatapackComponent for NoiseSettings {
    fn resource_location(&self) -> &ResourceLocation {
        &self.location
    }

    fn to_json(&self) -> Value {
        if let Some(terrain) = &self.terrain {
            return terrain.to_json(self, false);
        }
        let mut map = serde_json::Map::new();
        map.insert(
            "sea_level".to_string(),
            Value::Number(self.sea_level.into()),
        );
        map.insert(
            "disable_mob_generation".to_string(),
            Value::Bool(self.disable_mob_generation),
        );
        map.insert(
            "aquifers_enabled".to_string(),
            Value::Bool(self.aquifers_enabled),
        );
        map.insert(
            "ore_veins_enabled".to_string(),
            Value::Bool(self.ore_veins_enabled),
        );
        map.insert(
            "legacy_random_source".to_string(),
            Value::Bool(self.legacy_random_source),
        );
        map.insert("default_block".to_string(), self.default_block.clone());
        map.insert("default_fluid".to_string(), self.default_fluid.clone());
        if let Some(ref v) = self.noise_router {
            map.insert("noise_router".to_string(), v.clone());
        }
        if let Some(ref v) = self.spawn_target {
            map.insert("spawn_target".to_string(), v.clone());
        }
        if let Some(ref v) = self.surface_rule {
            map.insert("surface_rule".to_string(), v.clone());
        }
        Value::Object(map)
    }

    fn validate(&self) -> SandResult<()> {
        if !(MIN_SEA_LEVEL..=MAX_SEA_LEVEL).contains(&self.sea_level) {
            return Err(validation::error(
                &self.location,
                KIND,
                "sea_level",
                &format!(
                    "sea_level must be in {MIN_SEA_LEVEL}..={MAX_SEA_LEVEL}; received {}",
                    self.sea_level
                ),
            ));
        }
        if let Some(terrain) = &self.terrain {
            terrain
                .block
                .validate(&self.location, KIND, "default_block")?;
            terrain
                .fluid
                .validate(&self.location, KIND, "default_fluid")?;
            if terrain.min_y < MIN_SEA_LEVEL
                || terrain.height < 16
                || terrain.min_y % 16 != 0
                || terrain.height % 16 != 0
                || i64::from(terrain.min_y) + i64::from(terrain.height)
                    > i64::from(MAX_SEA_LEVEL) + 1
            {
                return Err(validation::error(
                    &self.location,
                    KIND,
                    "noise",
                    "min_y and height must be multiples of 16 defining a range within -2032..2032",
                ));
            }
            if !terrain.router.contains_key("final_density") {
                return Err(validation::error(
                    &self.location,
                    KIND,
                    "noise_router",
                    "final_density is required",
                ));
            }
            for (name, expr) in &terrain.router {
                if !ROUTER_CHANNELS.contains(&name.as_str()) {
                    return Err(validation::error(
                        &self.location,
                        KIND,
                        "noise_router",
                        &format!("unknown router channel `{name}`"),
                    ));
                }
                expr.validate_at(&self.location, name)?;
            }
            for (index, rule) in terrain.surface.iter().enumerate() {
                let (min, max) = (
                    rule.min_y.unwrap_or(MIN_SEA_LEVEL),
                    rule.max_y.unwrap_or(MAX_SEA_LEVEL),
                );
                if min < MIN_SEA_LEVEL || max > MAX_SEA_LEVEL || min > max {
                    return Err(validation::error(
                        &self.location,
                        KIND,
                        &format!("surface[{index}]"),
                        "surface Y bounds must be ordered and lie within -2032..=2031",
                    ));
                }
                if let Some((_, min, max)) = &rule.noise_threshold
                    && (!min.is_finite() || !max.is_finite() || min > max)
                {
                    return Err(validation::error(
                        &self.location,
                        KIND,
                        &format!("surface[{index}].noise_threshold"),
                        "noise bounds must be finite and ordered",
                    ));
                }
                for (field, depth) in [
                    ("floor_depth", rule.floor_depth),
                    ("ceiling_depth", rule.ceiling_depth),
                ] {
                    if depth.is_some_and(|value| value > 4064) {
                        return Err(validation::error(
                            &self.location,
                            KIND,
                            &format!("surface[{index}].{field}"),
                            "surface depth must be in 0..=4064",
                        ));
                    }
                }
            }
            return Ok(());
        }
        validation::require_json_object(
            &self.location,
            KIND,
            "default_block",
            &self.default_block,
        )?;
        validation::require_json_object(
            &self.location,
            KIND,
            "default_fluid",
            &self.default_fluid,
        )?;
        if let Some(ref v) = self.noise_router {
            validation::require_json_object(&self.location, KIND, "noise_router", v)?;
        }
        if let Some(ref v) = self.spawn_target {
            validation::require_json_array(&self.location, KIND, "spawn_target", v)?;
        }
        if let Some(ref v) = self.surface_rule {
            validation::require_json_object(&self.location, KIND, "surface_rule", v)?;
        }
        Ok(())
    }

    fn try_content_for(
        &self,
        caps: Option<&sand_version::VersionCaps>,
    ) -> SandResult<ComponentContent> {
        self.validate()?;
        let modern = caps.is_some_and(|caps| caps.is_at_least(26, 3, 0));
        Ok(ComponentContent::Json(match &self.terrain {
            Some(terrain) => terrain.to_json(self, modern),
            None => self.to_json(),
        }))
    }

    fn component_dir(&self) -> &'static str {
        "worldgen/noise_settings"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location() -> ResourceLocation {
        ResourceLocation::new("my_pack", "custom_overworld").unwrap()
    }

    #[test]
    fn defaults_pass_validation() {
        let settings = NoiseSettings::new(location());
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn sea_level_out_of_range_rejected() {
        let settings = NoiseSettings::new(location()).sea_level(i32::MAX);
        let err = settings.validate().unwrap_err().to_string();
        assert!(err.contains("sea_level"), "{err}");
    }

    #[test]
    fn default_block_non_object_rejected() {
        let settings =
            NoiseSettings::new(location()).default_block(serde_json::json!("minecraft:stone"));
        let err = settings.validate().unwrap_err().to_string();
        assert!(err.contains("default_block"), "{err}");
    }

    #[test]
    fn default_fluid_non_object_rejected() {
        let settings =
            NoiseSettings::new(location()).default_fluid(serde_json::json!(["minecraft:water"]));
        assert!(settings.validate().is_err());
    }

    #[test]
    fn noise_router_non_object_rejected() {
        let settings = NoiseSettings::new(location()).noise_router(serde_json::json!([1, 2, 3]));
        let err = settings.validate().unwrap_err().to_string();
        assert!(err.contains("noise_router"), "{err}");
    }

    #[test]
    fn spawn_target_non_array_rejected() {
        let settings = NoiseSettings::new(location()).spawn_target(serde_json::json!({"a": 1}));
        let err = settings.validate().unwrap_err().to_string();
        assert!(err.contains("spawn_target"), "{err}");
    }

    #[test]
    fn surface_rule_non_object_rejected() {
        let settings = NoiseSettings::new(location()).surface_rule(serde_json::json!([1, 2]));
        let err = settings.validate().unwrap_err().to_string();
        assert!(err.contains("surface_rule"), "{err}");
    }

    #[test]
    fn raw_sections_valid_shapes_still_accepted() {
        let settings = NoiseSettings::new(location())
            .noise_router(serde_json::json!({"barrier": 0.0}))
            .spawn_target(serde_json::json!([{"priority": 0}]))
            .surface_rule(serde_json::json!({"type": "minecraft:sequence", "sequence": []}));
        assert!(settings.validate().is_ok());
        let json = settings.to_json();
        assert_eq!(json["surface_rule"]["type"], "minecraft:sequence");
    }
}
