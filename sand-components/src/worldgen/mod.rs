//! Worldgen builders for `data/<namespace>/worldgen/` JSON files in Sand's 26+ baseline.
//!
//! This module provides builders for the most commonly customized worldgen types.
//! More complex worldgen (noise settings, processor lists, etc.) can be supplied
//! via the `raw` constructors that accept arbitrary JSON.

pub mod biome;
pub mod configured_carver;
pub mod configured_feature;
pub mod density_function;
pub mod dimension;
pub mod dimension_type;
pub mod generator;
pub mod noise;
pub mod noise_settings;
pub mod placed_feature;
pub mod processor_list;
pub mod providers;
pub mod structure;
pub mod structure_set;
pub mod template_pool;

pub use biome::{Biome, CarvingStep, SpawnCost};
pub use configured_carver::{CarverFloatRange, CaveCarverConfig, ConfiguredCarver};
pub use configured_feature::{ConfiguredFeature, OreConfig, OreTarget, RuleTest};
pub use density_function::{
    DensityFunction, DensityFunctionBinaryOp, DensityFunctionExpr, DensityFunctionUnaryOp,
};
pub use dimension::Dimension;
pub use dimension_type::{DimensionType, MonsterSpawnLightLevel};
pub use noise::Noise;
pub use noise_settings::{NoiseSettings, TerrainSurface};
pub use placed_feature::{PlacedFeature, PlacementModifier};
pub use processor_list::{Processor, ProcessorList, ProcessorRule};
pub use providers::{
    BlockState, BlockStateProvider, HeightProvider, Heightmap, VerticalAnchor, WeightedBlockState,
};
pub use structure::{
    BiomeSelector, GenerationStep, JigsawConfig, MobCategory, SpawnBoundingBox, SpawnEntry,
    SpawnOverride, Structure, TerrainAdaptation,
};
pub use structure_set::{
    ExclusionZone, FrequencyReductionMethod, SpreadType, StructureEntry, StructurePlacement,
    StructureSet,
};
pub use template_pool::{PoolElement, PoolEntry, ProcessorsRef, Projection, TemplatePool};

pub use generator::{
    BiomeSource, ClimateBiome, FlatGenerator, FlatLayer, Generator, NoiseGenerator,
    NoiseSettingsRef, VanillaNoiseSettings,
};
