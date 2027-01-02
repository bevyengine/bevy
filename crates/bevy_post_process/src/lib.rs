#![expect(missing_docs, reason = "Not all docs are written yet, see #3492.")]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc(
    html_logo_url = "https://bevy.org/assets/icon.png",
    html_favicon_url = "https://bevy.org/assets/icon.png"
)]

pub mod auto_exposure;
pub mod bloom;
pub mod dof;
pub mod effect_stack;
pub mod motion_blur;
pub mod msaa_writeback;

use crate::{
    bloom::BloomPlugin, dof::DepthOfFieldPlugin, effect_stack::EffectStackPlugin,
    motion_blur::MotionBlurPlugin, msaa_writeback::MsaaWritebackPlugin,
};
use bevy_app::{App, Plugin};
use bevy_shader::load_shader_library;

/// Adds bloom, motion blur, depth of field, and chromatic aberration support.
#[derive(Default)]
pub struct PostProcessPlugin;

impl Plugin for PostProcessPlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "gaussian_blur.wesl");

        app.add_plugins((
            MsaaWritebackPlugin,
            BloomPlugin,
            MotionBlurPlugin,
            DepthOfFieldPlugin,
            EffectStackPlugin,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_app::{SubApp, TaskPoolPlugin};
    use bevy_asset::{AssetApp, AssetPlugin};
    use bevy_core_pipeline::{
        core_3d::Core3dPlugin,
        fullscreen_material::{
            fullscreen_material_system, FullscreenMaterial, FullscreenMaterialPlugin,
        },
        tonemapping::tonemapping,
        Core3d,
    };
    use bevy_ecs::{
        prelude::*,
        schedule::{SystemKey, SystemSetKey},
    };
    use bevy_image::Image;
    use bevy_render::{
        extract_component::ExtractComponent, render_resource::ShaderType, RenderApp,
    };
    use bevy_shader::{Shader, ShaderLoader, ShaderRef};

    #[derive(Component, ExtractComponent, Clone, Copy, ShaderType, Default)]
    #[extract_app(RenderApp)]
    struct TestMaterial {
        intensity: f32,
    }

    impl FullscreenMaterial for TestMaterial {
        fn fragment_shader() -> ShaderRef {
            ShaderRef::Default
        }
    }

    #[test]
    fn default_fullscreen_material_precedes_post_process_effects() {
        assert_material_precedes(MotionBlurPlugin, motion_blur::motion_blur);
        assert_material_precedes(BloomPlugin, bloom::bloom);
        assert_material_precedes(DepthOfFieldPlugin, dof::depth_of_field);
        assert_material_precedes(EffectStackPlugin, effect_stack::post_processing);
    }

    pub(super) fn assert_material_precedes<M>(plugin: impl Plugin, effect: impl IntoSystemSet<M>) {
        let mut app = App::new();
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_asset_loader::<ShaderLoader>();
        app.insert_sub_app(RenderApp, SubApp::new());
        app.add_plugins((
            Core3dPlugin,
            plugin,
            FullscreenMaterialPlugin::<TestMaterial>::default(),
        ));

        let world = app.sub_app_mut(RenderApp).world_mut();
        let mut schedule = world.resource_mut::<Schedules>().remove(Core3d).unwrap();
        schedule.initialize(world).unwrap();
        let graph = schedule.graph();
        let system = |set| {
            let systems = graph.systems_in_set(set).unwrap();
            assert_eq!(systems.len(), 1);
            systems[0]
        };
        let material = system(
            fullscreen_material_system::<TestMaterial>
                .into_system_set()
                .intern(),
        );
        let sets = graph
            .hierarchy()
            .clone()
            .group_by_key::<SystemSetKey, SystemKey>(0)
            .unwrap();
        let order = sets
            .flatten(graph.dependency().clone(), |_, _, _, _| {})
            .analyze()
            .unwrap();
        for effect in [
            effect.into_system_set().intern(),
            tonemapping.into_system_set().intern(),
        ] {
            assert!(
                order
                    .transitive_closure()
                    .contains_edge(material, system(effect)),
                "{effect:?}"
            );
        }
    }
}
