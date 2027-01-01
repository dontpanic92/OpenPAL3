use radiance::ui::{
    ControlKind, UiInspectionCollector, UiInspectionPass, UiInspectionSpace, UiInspectionTarget,
    UiInspector, UiLayerId, UiNode, UiRect, UiScreenId, UiTree, UiTreeId,
};

#[test]
fn inspector_draws_current_geometry_and_drops_rebound_selection() {
    let mut context = imgui::Context::create();
    context.set_ini_filename(None);
    context.io_mut().display_size = [800., 600.];
    context.io_mut().display_framebuffer_scale = [2., 2.];
    context.fonts().build_rgba32_texture();
    let target = UiInspectionTarget {
        screen: UiScreenId(1),
        layer: UiLayerId(2),
        tree: UiTreeId(3),
        node: 4,
        binding: Some(5),
    };
    let snapshot = |frame, x, binding| {
        let mut node = UiNode::new(
            target.node,
            "Widget",
            UiRect::new(x, 100., 40., 30.),
            ControlKind::Static,
        );
        node.set_binding_key(Some(binding));
        let tree = UiTree::from_roots(vec![node]);
        let prepared = tree.artwork_frame([0.; 2], 1., None, None);
        let mut collector = UiInspectionCollector::new(
            target.screen,
            frame,
            UiRect::new(0., 0., 800., 600.),
            [2.; 2],
        );
        collector.layer(target.layer, "Panel", false, |layer| {
            layer.capture_tree(target.tree, &tree, &prepared, UiInspectionPass::Painted);
        });
        collector.finish()
    };

    let mut inspector = UiInspector::default();
    assert!(inspector.select(&snapshot(1, 550., 5), target));
    let host_to_imgui = UiInspectionSpace::Local {
        origin: [0.; 2],
        scale: [1.25; 2],
    };
    inspector.draw_in_space(context.frame(), Some(&snapshot(2, 520., 5)), host_to_imgui);
    assert!(context.render().draw_lists().any(|list| {
        list.vtx_buffer()
            .iter()
            .any(|v| (649. ..702.).contains(&v.pos[0]) && (124. ..165.).contains(&v.pos[1]))
    }));
    assert_eq!(inspector.selected(), Some(target));
    inspector.draw_in_space(context.frame(), Some(&snapshot(3, 520., 6)), host_to_imgui);
    assert!(!context.render().draw_lists().any(|list| {
        list.vtx_buffer()
            .iter()
            .any(|v| (649. ..702.).contains(&v.pos[0]) && (124. ..165.).contains(&v.pos[1]))
    }));
    assert_eq!(inspector.selected(), None);

    let current = snapshot(4, 520., 6);
    inspector.arm_pick();
    context.io_mut().add_mouse_pos_event([665., 140.]);
    context
        .io_mut()
        .add_mouse_button_event(imgui::MouseButton::Left, true);
    assert!(inspector.blocks_pointer(), "block before gameplay update");
    inspector.draw_in_space(context.frame(), Some(&current), host_to_imgui);
    context.render();
    assert_eq!(
        inspector.selected(),
        Some(UiInspectionTarget {
            binding: Some(6),
            ..target
        })
    );
    assert!(inspector.blocks_pointer(), "block while the pick is held");
    context
        .io_mut()
        .add_mouse_button_event(imgui::MouseButton::Left, false);
    assert!(
        inspector.blocks_pointer(),
        "block before the release update"
    );
    inspector.draw_in_space(context.frame(), Some(&current), host_to_imgui);
    context.render();
    assert!(!inspector.blocks_pointer());

    context.io_mut().add_mouse_pos_event([80., 80.]);
    UiInspector::draw_passive(context.frame(), &current);
    assert!(context.render().total_vtx_count > 0);
    context
        .io_mut()
        .add_mouse_button_event(imgui::MouseButton::Left, true);
    let ui = context.frame();
    UiInspector::draw_passive(ui, &current);
    assert!(!ui.io().want_capture_mouse);
    context.render();
}
