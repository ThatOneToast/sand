//! Builder for `data/<namespace>/worldgen/configured_carver/<id>.json`.
//!
//! A configured carver pairs a carver type with the config that carver type
//! expects. [`crate::worldgen::Biome::carver_step`] then references a
//! configured carver by typed ID, grouped by carving step (`air`/`liquid`).
//!
//! This module models the common vanilla `minecraft:cave` and
//! `minecraft:nether_cave` carver shapes, which share the same config
//! (`CaveCarverConfig`). Vanilla's carver schemas are version-sensitive, so
//! anything outside that slice — including modded carver types — uses the
//! explicitly named [`ConfiguredCarver::raw`] escape hatch rather than
//! anonymous JSON on the normal path. `CaveCarverConfig::config_field` is a
//! narrower escape hatch for extra config keys (for example
//! `horizontal_radius_multiplier`) on an otherwise typed cave-shaped config.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::component::DatapackComponent;
use crate::error::Result as SandResult;
use crate::raw::RawJson;
use crate::registry::ConfiguredCarverId;
use crate::resource_location::ResourceLocation;
use crate::validation;
use crate::worldgen::providers::{HeightProvider, VerticalAnchor};

const KIND: &str = "worldgen/configured_carver";

/// Serialize an `f32` through its own shortest decimal representation.
///
/// `serde_json::json!`/`to_value` on an `f32` widen it to `f64` by bit
/// pattern, which surfaces the `f32`'s binary rounding error in the JSON
/// text (e.g. `0.15f32` becomes `0.15000000596046448`). Round-tripping
/// through `f32`'s `Display` (which is shortest-round-trip) avoids that.
fn f32_to_json(value: f32) -> Value {
    Value::from(value.to_string().parse::<f64>().unwrap())
}

/// Config keys `CaveCarverConfig` models directly; `config_field` refuses to
/// override these.
const TYPED_CONFIG_FIELDS: &[&str] = &["probability", "y", "yScale", "lava_level"];

#[sand_macros::api(
    registry = sand_api_contract,
    path = "sand::component::CarverFloatRange",
    aliases = ["sand::prelude::CarverFloatRange"],
    module = "sand::component",
    summary = "A `minecraft:uniform` float provider (`{\"type\": \"minecraft:uniform\", \"min_inclusive\": …, \"max_inclusive\": …}`), used for the `yScale` field of cave-shaped carver configs.",
    context = "A `minecraft:uniform` float provider (`{\"type\": \"minecraft:uniform\", \"min_inclusive\": …, \"max_inclusive\": …}`), used for the `yScale` field of cave-shaped carver configs. This semantic component model describes a datapack resource or gameplay value; JSON serialization and exporter bookkeeping remain implementation details.",
    minecraft = "The value serializes to the matching version-aware Minecraft datapack JSON schema when the project is exported.",
    use_when = ["Defining a typed advancement, recipe, loot table, worldgen resource, item property, or related datapack component"],
    avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
    example = "use sand::component::CarverFloatRange;",
)]
/// A `minecraft:uniform` float provider (`{"type": "minecraft:uniform",
/// "min_inclusive": …, "max_inclusive": …}`), used for the `yScale` field of
/// cave-shaped carver configs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CarverFloatRange {
    min_inclusive: f32,
    max_inclusive: f32,
}

impl CarverFloatRange {
    /// Create a uniformly sampled inclusive float range.
    #[sand_macros::api(
        registry = sand_api_contract,
        path = "sand::component::CarverFloatRange::new",
        aliases = ["sand::prelude::CarverFloatRange::new"],
        module = "sand::component",
        kind = "method",
        summary = "Create a uniformly sampled inclusive float range.",
        context = "Create a uniformly sampled inclusive float range. This semantic component model describes a datapack resource or gameplay value; JSON serialization and exporter bookkeeping remain implementation details.",
        minecraft = "The value serializes to the matching version-aware Minecraft datapack JSON schema when the project is exported.",
        use_when = ["Defining a typed advancement, recipe, loot table, worldgen resource, item property, or related datapack component"],
        avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
        params(min_inclusive = "`min_inclusive` is used when creating a uniformly sampled inclusive float range.", max_inclusive = "`max_inclusive` is used when creating a uniformly sampled inclusive float range."),
        returns = "A `CarverFloatRange` representing a uniformly sampled inclusive float range.",
        example = "use sand::prelude::*;\n\nfn demonstrate(min_inclusive: f32, max_inclusive: f32)  {\n    let carver_float_range = sand::component::CarverFloatRange::new(min_inclusive, max_inclusive);\n}",
    )]
    pub fn new(min_inclusive: f32, max_inclusive: f32) -> Self {
        Self {
            min_inclusive,
            max_inclusive,
        }
    }

    fn to_json(self) -> Value {
        serde_json::json!({
            "type": "minecraft:uniform",
            "min_inclusive": f32_to_json(self.min_inclusive),
            "max_inclusive": f32_to_json(self.max_inclusive),
        })
    }

    fn validate(self, location: &ResourceLocation, field: &str) -> SandResult<()> {
        validation::require_finite_f32(
            location,
            KIND,
            &format!("{field}.min_inclusive"),
            self.min_inclusive,
        )?;
        validation::require_finite_f32(
            location,
            KIND,
            &format!("{field}.max_inclusive"),
            self.max_inclusive,
        )?;
        if self.min_inclusive > self.max_inclusive {
            return Err(validation::error(
                location,
                KIND,
                field,
                &format!(
                    "min_inclusive must not exceed max_inclusive; received {}..={}",
                    self.min_inclusive, self.max_inclusive
                ),
            ));
        }
        Ok(())
    }
}

#[sand_macros::api(
    registry = sand_api_contract,
    path = "sand::component::CaveCarverConfig",
    aliases = ["sand::prelude::CaveCarverConfig"],
    module = "sand::component",
    summary = "Config shared by the `minecraft:cave` and `minecraft:nether_cave` carver types.",
    context = "Config shared by the `minecraft:cave` and `minecraft:nether_cave` carver types. This semantic component model describes a datapack resource or gameplay value; JSON serialization and exporter bookkeeping remain implementation details.",
    minecraft = "The value serializes to the matching version-aware Minecraft datapack JSON schema when the project is exported.",
    use_when = ["Defining a typed advancement, recipe, loot table, worldgen resource, item property, or related datapack component"],
    avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
    example = "use sand::component::CaveCarverConfig;",
)]
/// Config shared by the `minecraft:cave` and `minecraft:nether_cave` carver
/// types.
#[derive(Debug, Clone, PartialEq)]
pub struct CaveCarverConfig {
    probability: f32,
    y: HeightProvider,
    y_scale: CarverFloatRange,
    lava_level: VerticalAnchor,
    extra_fields: BTreeMap<String, RawJson>,
}

impl CaveCarverConfig {
    /// Create a cave-shaped carver config.
    ///
    /// `probability` (`0..=1`) is the per-chunk chance this carver runs.
    #[sand_macros::api(
        registry = sand_api_contract,
        path = "sand::component::CaveCarverConfig::new",
        aliases = ["sand::prelude::CaveCarverConfig::new"],
        module = "sand::component",
        kind = "method",
        summary = "Create a cave-shaped carver config. `probability` (`0..=1`) is the per-chunk chance this carver runs.",
        context = "Create a cave-shaped carver config. `probability` (`0..=1`) is the per-chunk chance this carver runs. This semantic component model describes a datapack resource or gameplay value; JSON serialization and exporter bookkeeping remain implementation details.",
        minecraft = "The value serializes to the matching version-aware Minecraft datapack JSON schema when the project is exported.",
        use_when = ["Defining a typed advancement, recipe, loot table, worldgen resource, item property, or related datapack component"],
        avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
        params(probability = "`probability` (`0..=1`) is the per-chunk chance this carver runs.", y = "`y` provides the y-coordinate used to create a cave-shaped carver config. `probability` (`0..=1`) is the per-chunk chance this carver runs.", y_scale = "`y_scale` provides the accepted numeric range used to create a cave-shaped carver config. `probability` (`0..=1`) is the per-chunk chance this carver runs.", lava_level = "`lava_level` is used when creating a cave-shaped carver config. `probability` (`0..=1`) is the per-chunk chance this carver runs."),
        returns = "A `CaveCarverConfig` representing a cave-shaped carver config. `probability` (`0..=1`) is the per-chunk chance this carver runs.",
        example = "use sand::prelude::*;\n\nfn demonstrate(probability: f32, y: sand::component::HeightProvider, y_scale: sand::component::CarverFloatRange, lava_level: sand::component::VerticalAnchor)  {\n    let cave_carver_config = sand::component::CaveCarverConfig::new(probability, y, y_scale, lava_level);\n}",
    )]
    pub fn new(
        probability: f32,
        y: HeightProvider,
        y_scale: CarverFloatRange,
        lava_level: VerticalAnchor,
    ) -> Self {
        Self {
            probability,
            y,
            y_scale,
            lava_level,
            extra_fields: BTreeMap::new(),
        }
    }

    /// Add a modded or version-specific config key not represented by the
    /// typed fields (for example `horizontal_radius_multiplier`).
    ///
    /// Typed field names (`probability`, `y`, `yScale`, `lava_level`) cannot
    /// be overridden through this escape hatch.
    #[sand_macros::api(
        registry = sand_api_contract,
        path = "sand::component::CaveCarverConfig::config_field",
        aliases = ["sand::prelude::CaveCarverConfig::config_field"],
        module = "sand::component",
        kind = "method",
        summary = "Add a modded or version-specific config key not represented by the typed fields (for example `horizontal_radius_multiplier`).",
        context = "Add a modded or version-specific config key not represented by the typed fields (for example `horizontal_radius_multiplier`). Typed field names (`probability`, `y`, `yScale`, `lava_level`) cannot be overridden through this escape hatch.",
        minecraft = "The value serializes to the matching version-aware Minecraft datapack JSON schema when the project is exported.",
        use_when = ["Defining a typed advancement, recipe, loot table, worldgen resource, item property, or related datapack component"],
        avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
        params(key = "`key` provides the key that identifies the setting or entry used to add a modded or version-specific config key not represented by the typed fields (for example `horizontal_radius_multiplier`).", value = "`value` provides the value being applied or compared used to add a modded or version-specific config key not represented by the typed fields (for example `horizontal_radius_multiplier`)."),
        returns = "The `CaveCarverConfig` value with the documented change applied to add a modded or version-specific config key not represented by the typed fields (for example `horizontal_radius_multiplier`).",
        example = "use sand::prelude::*;\n\nfn demonstrate(cave_carver_config_value: sand::component::CaveCarverConfig, key: impl Into < String >, value: sand::component::RawJson)  {\n    let updated_cave_carver_config = cave_carver_config_value.config_field(key, value);\n}",
    )]
    pub fn config_field(mut self, key: impl Into<String>, value: RawJson) -> Self {
        self.extra_fields.insert(key.into(), value);
        self
    }

    fn to_json(&self) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("probability".into(), f32_to_json(self.probability));
        map.insert("y".into(), self.y.to_json());
        map.insert("yScale".into(), self.y_scale.to_json());
        map.insert("lava_level".into(), self.lava_level.to_json());
        for (key, value) in &self.extra_fields {
            map.insert(key.clone(), value.as_value().clone());
        }
        Value::Object(map)
    }

    fn validate(&self, location: &ResourceLocation) -> SandResult<()> {
        validation::require_finite_f32(location, KIND, "config.probability", self.probability)?;
        if !(0.0..=1.0).contains(&self.probability) {
            return Err(validation::error(
                location,
                KIND,
                "config.probability",
                &format!(
                    "probability must be in 0..=1; received {}",
                    self.probability
                ),
            ));
        }
        self.y.validate(location, KIND, "config.y")?;
        self.y_scale.validate(location, "config.yScale")?;
        self.lava_level
            .validate(location, KIND, "config.lava_level")?;
        for key in self.extra_fields.keys() {
            validation::require_non_empty(location, KIND, "config_field", key)?;
            validation::reject_whitespace_only(location, KIND, "config_field", key)?;
            validation::reject_control_chars(location, KIND, "config_field", key)?;
            if TYPED_CONFIG_FIELDS.contains(&key.as_str()) {
                return Err(validation::error(
                    location,
                    KIND,
                    "config_field",
                    &format!("config field `{key}` would override a typed field"),
                ));
            }
        }
        Ok(())
    }
}

/// The typed carver type and its config.
#[derive(Debug, Clone, PartialEq)]
enum Carver {
    Cave(CaveCarverConfig),
    NetherCave(CaveCarverConfig),
    AuthoredCave {
        probability: f32,
        height: HeightProvider,
    },
    Raw {
        carver_type: ResourceLocation,
        config: RawJson,
    },
}

impl Carver {
    fn carver_type(&self) -> String {
        match self {
            Self::Cave(_) | Self::AuthoredCave { .. } => "minecraft:cave".to_string(),
            Self::NetherCave(_) => "minecraft:nether_cave".to_string(),
            Self::Raw { carver_type, .. } => carver_type.to_string(),
        }
    }

    fn config_json(&self) -> Value {
        match self {
            Self::Cave(config) | Self::NetherCave(config) => config.to_json(),
            Self::AuthoredCave {
                probability,
                height,
            } => Self::authored_config(*probability, height, false),
            Self::Raw { config, .. } => config.as_value().clone(),
        }
    }
    fn authored_config(probability: f32, height: &HeightProvider, modern: bool) -> Value {
        let uniform = |min, max| {
            serde_json::json!({
                "type": "minecraft:uniform", "min_inclusive": min, "max_exclusive": max,
            })
        };
        let mut value = serde_json::json!({
            "probability": f32_to_json(probability),
            "y": height.to_json(),
            "horizontal_radius_multiplier": uniform(0.7, 1.4),
            "vertical_radius_multiplier": uniform(0.8, 1.3),
            "floor_level": uniform(-1.0, -0.4),
        });
        if modern {
            value["type"] = serde_json::json!("minecraft:cave");
            value["room_vertical_radius_multiplier"] = uniform(0.1, 0.9);
            value["count"] = serde_json::json!({
                "type": "minecraft:very_biased_to_bottom", "min_inclusive": 0, "max_inclusive": 14,
            });
            value["thickness"] = serde_json::json!({
                "type": "minecraft:trapezoid", "min": 0.0, "max": 3.0, "plateau": 1.0,
            });
            value["weird_thickness_bias"] = serde_json::json!(true);
        } else {
            value["yScale"] = uniform(0.1, 0.9);
            value["lava_level"] = serde_json::json!({"above_bottom": 0});
            value["replaceable"] = serde_json::json!("#minecraft:overworld_carver_replaceables");
        }
        value
    }
}

#[sand_macros::api(
    registry = sand_api_contract,
    path = "sand::component::ConfiguredCarver",
    aliases = ["sand::prelude::ConfiguredCarver"],
    module = "sand::component",
    summary = "A configured carver definition (`data/<namespace>/worldgen/configured_carver/<id>.json`).",
    context = "A configured carver definition (`data/<namespace>/worldgen/configured_carver/<id>.json`). This semantic component model describes a datapack resource or gameplay value; JSON serialization and exporter bookkeeping remain implementation details.",
    minecraft = "The value serializes to the matching version-aware Minecraft datapack JSON schema when the project is exported.",
    use_when = ["Defining a typed advancement, recipe, loot table, worldgen resource, item property, or related datapack component"],
    avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
    example = "use sand::component::ConfiguredCarver;",
)]
/// A configured carver definition
/// (`data/<namespace>/worldgen/configured_carver/<id>.json`).
///
/// ```
/// use sand_components::{DatapackComponent, ResourceLocation};
/// use sand_components::worldgen::ConfiguredCarver;
/// use sand_components::worldgen::configured_carver::{CarverFloatRange, CaveCarverConfig};
/// use sand_components::worldgen::providers::{HeightProvider, VerticalAnchor};
///
/// let carver = ConfiguredCarver::cave(
///     ResourceLocation::new("example", "shallow_cave").unwrap(),
///     CaveCarverConfig::new(
///         0.15,
///         HeightProvider::absolute(0),
///         CarverFloatRange::new(0.1, 0.9),
///         VerticalAnchor::Absolute(-54),
///     ),
/// );
/// assert_eq!(carver.component_dir(), "worldgen/configured_carver");
/// assert_eq!(carver.to_json()["type"], "minecraft:cave");
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct ConfiguredCarver {
    location: ResourceLocation,
    carver: Carver,
}

impl ConfiguredCarver {
    /// Build a vanilla cave carver whose shape follows the target version.
    #[sand_macros::api(
        registry = sand_api_contract,
        path = "sand::component::ConfiguredCarver::authored_cave",
        aliases = ["sand::prelude::ConfiguredCarver::authored_cave"],
        module = "sand::component",
        summary = "Build a vanilla cave carver whose shape follows the target version.",
        context = "Reference its ID from a Biome and set the probability and sampled absolute or relative height.",
        minecraft = "Writes worldgen/configured_carver through 26.2 and worldgen/carver on 26.3.",
        use_when = ["Authoring native caves in a custom biome"],
        avoid_when = ["Reusing a built-in carver by its registry ID"],
        params(location = "Registry identity.", probability = "Per-chunk chance in 0..=1.", height = "Sampling range for cave starts."),
        returns = "A version-aware default cave carver.",
        example = "use sand::component::{ConfiguredCarver, HeightProvider};",
    )]
    pub fn authored_cave(
        location: ResourceLocation,
        probability: f32,
        height: HeightProvider,
    ) -> Self {
        Self {
            location,
            carver: Carver::AuthoredCave {
                probability,
                height,
            },
        }
    }

    /// A `minecraft:cave` carver.
    #[sand_macros::api(
        registry = sand_api_contract,
        path = "sand::component::ConfiguredCarver::cave",
        aliases = ["sand::prelude::ConfiguredCarver::cave"],
        module = "sand::component",
        kind = "method",
        summary = "A `minecraft:cave` carver.",
        context = "A `minecraft:cave` carver. This semantic component model describes a datapack resource or gameplay value; JSON serialization and exporter bookkeeping remain implementation details.",
        minecraft = "The value serializes to the matching version-aware Minecraft datapack JSON schema when the project is exported.",
        use_when = ["Defining a typed advancement, recipe, loot table, worldgen resource, item property, or related datapack component"],
        avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
        params(location = "`location` provides the typed resource identifier or location used to use a `minecraft:cave` carver.", config = "`config` sets the config for a `minecraft:cave` carver."),
        returns = "A `ConfiguredCarver` configured for a `minecraft:cave` carver.",
        example = "use sand::prelude::*;\n\nfn demonstrate(location: sand::ResourceLocation, config: sand::component::CaveCarverConfig)  {\n    let configured_carver = sand::component::ConfiguredCarver::cave(location, config);\n}",
    )]
    pub fn cave(location: ResourceLocation, config: CaveCarverConfig) -> Self {
        Self {
            location,
            carver: Carver::Cave(config),
        }
    }

    /// A `minecraft:nether_cave` carver.
    #[sand_macros::api(
        registry = sand_api_contract,
        path = "sand::component::ConfiguredCarver::nether_cave",
        aliases = ["sand::prelude::ConfiguredCarver::nether_cave"],
        module = "sand::component",
        kind = "method",
        summary = "A `minecraft:nether_cave` carver.",
        context = "A `minecraft:nether_cave` carver. This semantic component model describes a datapack resource or gameplay value; JSON serialization and exporter bookkeeping remain implementation details.",
        minecraft = "The value serializes to the matching version-aware Minecraft datapack JSON schema when the project is exported.",
        use_when = ["Defining a typed advancement, recipe, loot table, worldgen resource, item property, or related datapack component"],
        avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
        params(location = "`location` provides the typed resource identifier or location used to use a `minecraft:nether_cave` carver.", config = "`config` sets the config for a `minecraft:nether_cave` carver."),
        returns = "A `ConfiguredCarver` configured for a `minecraft:nether_cave` carver.",
        example = "use sand::prelude::*;\n\nfn demonstrate(location: sand::ResourceLocation, config: sand::component::CaveCarverConfig)  {\n    let configured_carver = sand::component::ConfiguredCarver::nether_cave(location, config);\n}",
    )]
    pub fn nether_cave(location: ResourceLocation, config: CaveCarverConfig) -> Self {
        Self {
            location,
            carver: Carver::NetherCave(config),
        }
    }

    /// Author a configured carver from an explicitly raw carver type and
    /// config object.
    ///
    /// Prefer [`ConfiguredCarver::cave`] / [`ConfiguredCarver::nether_cave`].
    /// This escape hatch exists for modded carver types and for vanilla
    /// configs outside the typed slice. The config must still be a JSON
    /// object.
    #[sand_macros::api(
        registry = sand_api_contract,
        path = "sand::component::ConfiguredCarver::raw",
        aliases = ["sand::prelude::ConfiguredCarver::raw"],
        module = "sand::component",
        kind = "method",
        summary = "Author a configured carver from an explicitly raw carver type and config object.",
        context = "Author a configured carver from an explicitly raw carver type and config object. Prefer [`ConfiguredCarver::cave`] / [`ConfiguredCarver::nether_cave`]. This escape hatch exists for modded carver types and for vanilla configs outside the typed slice. The config must still be a JSON object.",
        minecraft = "Prefer [`ConfiguredCarver::cave`] / [`ConfiguredCarver::nether_cave`]. This escape hatch exists for modded carver types and for vanilla configs outside the typed slice. The config must still be a JSON object.",
        use_when = ["Prefer [`ConfiguredCarver::cave`] / [`ConfiguredCarver::nether_cave`]. This escape hatch exists for modded carver types and for vanilla configs outside the typed slice. The config must still be a JSON object."],
        avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
        params(location = "`location` provides the typed resource identifier or location used to use author a configured carver from an explicitly raw carver type and config object.", carver_type = "`carver_type` provides the typed Minecraft resource identifier used to use author a configured carver from an explicitly raw carver type and config object.", config = "`config` sets the config for author a configured carver from an explicitly raw carver type and config object."),
        returns = "A `ConfiguredCarver` configured for author a configured carver from an explicitly raw carver type and config object.",
        example = "use sand::prelude::*;\n\nfn demonstrate(location: sand::ResourceLocation, carver_type: sand::ResourceLocation, config: sand::component::RawJson)  {\n    let configured_carver = sand::component::ConfiguredCarver::raw(location, carver_type, config);\n}",
    )]
    pub fn raw(location: ResourceLocation, carver_type: ResourceLocation, config: RawJson) -> Self {
        Self {
            location,
            carver: Carver::Raw {
                carver_type,
                config,
            },
        }
    }

    /// The typed ID other worldgen components use to reference this carver.
    ///
    /// ```
    /// use sand_components::ResourceLocation;
    /// use sand_components::worldgen::configured_carver::{CarverFloatRange, CaveCarverConfig};
    /// use sand_components::worldgen::providers::{HeightProvider, VerticalAnchor};
    /// use sand_components::worldgen::ConfiguredCarver;
    ///
    /// let carver = ConfiguredCarver::cave(
    ///     ResourceLocation::new("example", "shallow_cave").unwrap(),
    ///     CaveCarverConfig::new(
    ///         0.15,
    ///         HeightProvider::absolute(0),
    ///         CarverFloatRange::new(0.1, 0.9),
    ///         VerticalAnchor::Absolute(-54),
    ///     ),
    /// );
    /// let id = carver.id();
    /// assert_eq!(id.as_resource_location().to_string(), "example:shallow_cave");
    /// ```
    #[sand_macros::api(
        registry = sand_api_contract,
        path = "sand::component::ConfiguredCarver::id",
        aliases = ["sand::prelude::ConfiguredCarver::id"],
        module = "sand::component",
        kind = "method",
        summary = "The typed ID other worldgen components use to reference this carver.",
        context = "The typed ID other worldgen components use to reference this carver. This semantic component model describes a datapack resource or gameplay value; JSON serialization and exporter bookkeeping remain implementation details.",
        minecraft = "The value serializes to the matching version-aware Minecraft datapack JSON schema when the project is exported.",
        use_when = ["Defining a typed advancement, recipe, loot table, worldgen resource, item property, or related datapack component"],
        avoid_when = ["Injecting unchecked JSON when the typed schema can represent the resource"],
        returns = "The `ConfiguredCarverId` value produced to use the typed ID other worldgen components use to reference this carver.",
        example = "use sand::ResourceLocation;\nuse {sand::component::CarverFloatRange, sand::component::CaveCarverConfig};\nuse {sand::component::HeightProvider, sand::component::VerticalAnchor};\nuse sand::component::ConfiguredCarver;\nlet carver = ConfiguredCarver::cave(\nResourceLocation::new(\"example\", \"shallow_cave\").unwrap(),\nCaveCarverConfig::new(\n0.15,\nHeightProvider::absolute(0),\nCarverFloatRange::new(0.1, 0.9),\nVerticalAnchor::Absolute(-54),\n),\n);\nlet id = carver.id();\nassert_eq!(id.as_resource_location().to_string(), \"example:shallow_cave\");",
    )]
    pub fn id(&self) -> ConfiguredCarverId {
        ConfiguredCarverId::custom(self.location.clone())
    }
}

impl DatapackComponent for ConfiguredCarver {
    fn resource_location(&self) -> &ResourceLocation {
        &self.location
    }

    fn to_json(&self) -> Value {
        serde_json::json!({
            "type": self.carver.carver_type(),
            "config": self.carver.config_json(),
        })
    }

    fn validate(&self) -> SandResult<()> {
        match &self.carver {
            Carver::Cave(config) | Carver::NetherCave(config) => config.validate(&self.location),
            Carver::AuthoredCave {
                probability,
                height,
            } => {
                if !(0.0..=1.0).contains(probability) {
                    return Err(validation::error(
                        &self.location,
                        KIND,
                        "probability",
                        "cave probability must be in 0..=1",
                    ));
                }
                height.validate(&self.location, KIND, "y")
            }
            Carver::Raw {
                carver_type,
                config,
            } => {
                validation::validate_resource_location_str(
                    &self.location,
                    KIND,
                    "type",
                    &carver_type.to_string(),
                )?;
                validation::require_json_object(&self.location, KIND, "config", config.as_value())
            }
        }
    }

    fn try_content_for(
        &self,
        caps: Option<&sand_version::VersionCaps>,
    ) -> SandResult<crate::component::ComponentContent> {
        if caps.is_some_and(|caps| caps.is_at_least(26, 3, 0)) {
            if let Carver::AuthoredCave {
                probability,
                height,
            } = &self.carver
            {
                self.validate()?;
                return Ok(crate::component::ComponentContent::Json(
                    Carver::authored_config(*probability, height, true),
                ));
            }
            return Err(validation::error(
                &self.location,
                KIND,
                "type",
                "26.3 replaces configured carvers and removes lava_level/replaceable semantics; target 26.2 for this builder or explicitly author worldgen/carver with RawComponent",
            ));
        }
        self.try_content()
    }

    fn component_dir_for(&self, caps: Option<&sand_version::VersionCaps>) -> &'static str {
        if caps.is_some_and(|caps| caps.is_at_least(26, 3, 0))
            && matches!(self.carver, Carver::AuthoredCave { .. })
        {
            "worldgen/carver"
        } else {
            self.component_dir()
        }
    }

    fn component_dir(&self) -> &'static str {
        "worldgen/configured_carver"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location() -> ResourceLocation {
        ResourceLocation::new("my_pack", "shallow_cave").unwrap()
    }

    fn config() -> CaveCarverConfig {
        CaveCarverConfig::new(
            0.15,
            HeightProvider::absolute(0),
            CarverFloatRange::new(0.1, 0.9),
            VerticalAnchor::Absolute(-54),
        )
    }

    #[test]
    fn cave_carver_shape_serializes_and_validates() {
        let carver = ConfiguredCarver::cave(location(), config());
        carver.validate().unwrap();
        assert_eq!(
            carver.to_json(),
            serde_json::json!({
                "type": "minecraft:cave",
                "config": {
                    "probability": 0.15,
                    "y": { "absolute": 0 },
                    "yScale": {
                        "type": "minecraft:uniform",
                        "min_inclusive": 0.1,
                        "max_inclusive": 0.9,
                    },
                    "lava_level": { "absolute": -54 },
                }
            })
        );
        assert_eq!(carver.component_dir(), "worldgen/configured_carver");
    }

    #[test]
    fn nether_cave_carver_shape_serializes() {
        let carver = ConfiguredCarver::nether_cave(location(), config());
        carver.validate().unwrap();
        assert_eq!(carver.to_json()["type"], "minecraft:nether_cave");
    }

    #[test]
    fn out_of_range_probability_is_rejected() {
        for probability in [f32::NAN, -0.1, 1.5] {
            let mut c = config();
            c.probability = probability;
            let carver = ConfiguredCarver::cave(location(), c);
            let err = carver.validate().unwrap_err().to_string();
            assert!(err.contains("config.probability"), "{err}");
        }
    }

    #[test]
    fn inverted_y_scale_range_is_rejected() {
        let mut c = config();
        c.y_scale = CarverFloatRange::new(0.9, 0.1);
        let carver = ConfiguredCarver::cave(location(), c);
        let err = carver.validate().unwrap_err().to_string();
        assert!(err.contains("config.yScale"), "{err}");
    }

    #[test]
    fn out_of_range_height_provider_is_rejected() {
        let mut c = config();
        c.y = HeightProvider::absolute(9000);
        let carver = ConfiguredCarver::cave(location(), c);
        assert!(carver.validate().is_err());
    }

    #[test]
    fn config_field_escape_hatch_extends_typed_config() {
        let carver = ConfiguredCarver::cave(
            location(),
            config().config_field(
                "horizontal_radius_multiplier",
                RawJson::new(serde_json::json!({
                    "type": "minecraft:uniform",
                    "min_inclusive": 0.7,
                    "max_inclusive": 1.4,
                })),
            ),
        );
        carver.validate().unwrap();
        assert_eq!(
            carver.to_json()["config"]["horizontal_radius_multiplier"]["min_inclusive"],
            0.7
        );
    }

    #[test]
    fn config_field_cannot_override_typed_field() {
        let carver = ConfiguredCarver::cave(
            location(),
            config().config_field("probability", RawJson::new(serde_json::json!(0.5))),
        );
        let err = carver.validate().unwrap_err().to_string();
        assert!(err.contains("config_field"), "{err}");
    }

    #[test]
    fn malformed_config_field_key_is_rejected() {
        let carver = ConfiguredCarver::cave(
            location(),
            config().config_field("", RawJson::new(serde_json::json!(1))),
        );
        assert!(carver.validate().is_err());
    }

    #[test]
    fn raw_escape_hatch_preserves_custom_carver_json() {
        let carver = ConfiguredCarver::raw(
            location(),
            ResourceLocation::new("modded", "arcane_cave").unwrap(),
            RawJson::new(serde_json::json!({"potency": 3})),
        );
        carver.validate().unwrap();
        assert_eq!(
            carver.to_json(),
            serde_json::json!({
                "type": "modded:arcane_cave",
                "config": {"potency": 3},
            })
        );
    }

    #[test]
    fn raw_config_with_invalid_top_level_shape_is_rejected() {
        for value in [
            serde_json::json!(5),
            serde_json::json!([{"type": "minecraft:cave"}]),
            serde_json::json!("cave"),
            serde_json::json!(null),
        ] {
            let carver = ConfiguredCarver::raw(
                location(),
                ResourceLocation::new("modded", "arcane_cave").unwrap(),
                RawJson::new(value),
            );
            let err = carver.validate().unwrap_err().to_string();
            assert!(err.contains("config"), "{err}");
        }
    }

    #[test]
    fn malformed_resource_ids_are_rejected_at_construction() {
        assert!("minecraft:bad path".parse::<ResourceLocation>().is_err());
        assert!("minecraft:Bad".parse::<ConfiguredCarverId>().is_err());
    }

    #[test]
    fn typed_id_accessor_matches_the_component_location() {
        let carver = ConfiguredCarver::cave(location(), config());
        assert_eq!(carver.id().to_string(), "my_pack:shallow_cave");
    }
}
