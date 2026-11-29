use super::{Recipe, Stage, parse};

#[test]
fn a_graphics_recipe_names_each_stage_and_its_offset() {
    let recipe = parse("size 4096\nstage VS 96 vs.bin 512\nstage PS 240 ps.bin 768\n").unwrap();
    let Recipe::Graphics { size, stages } = recipe else { panic!("not graphics") };
    assert_eq!(size, 4096);
    assert_eq!(
        stages,
        vec![
            Stage { name: "VS".into(), offset: 96, file: "vs.bin".into(), len: 512 },
            Stage { name: "PS".into(), offset: 240, file: "ps.bin".into(), len: 768 },
        ]
    );
}

#[test]
fn a_compute_recipe_carries_the_shader_and_its_root() {
    let recipe = parse(
        "compute\nnode_mask 1\nflags 0\nshader cs.bin 4096\nroot ../roots/abc.bin\n",
    )
    .unwrap();
    let Recipe::Compute { node_mask, flags, shader, root } = recipe else { panic!("not compute") };
    assert_eq!(node_mask, 1);
    assert_eq!(flags, 0);
    assert_eq!(shader, Stage { name: "CS".into(), offset: 0, file: "cs.bin".into(), len: 4096 });
    assert_eq!(root.as_deref(), Some("../roots/abc.bin"));
}

#[test]
fn a_compute_recipe_without_a_root_is_still_replayable() {
    let recipe = parse("compute\nnode_mask 0\nflags 0\nshader cs.bin 64\n").unwrap();
    assert!(matches!(recipe, Recipe::Compute { root: None, .. }));
}

#[test]
fn a_stage_pointer_outside_the_stream_is_refused() {
    let error = parse("size 64\nstage VS 60 vs.bin 8\n").unwrap_err();
    assert!(error.contains("does not fit"), "{error}");
}

#[test]
fn malformed_recipes_are_refused() {
    for text in ["", "hello", "compute\nnode_mask 0\nflags 0\n", "size 0\nstage VS 0 vs.bin 1\n",
                 "size 64\n", "size 64\nstage VS x vs.bin 1\n"] {
        assert!(parse(text).is_err(), "accepted {text:?}");
    }
}
