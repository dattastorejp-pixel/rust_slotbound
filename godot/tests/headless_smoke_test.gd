extends SceneTree

## Minimal CI-friendly smoke test for the Godot project.
## Run after the editor import/validation pass:
## godot --headless --path godot --script res://tests/headless_smoke_test.gd

func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var scene_path := "res://scenes/bootstrap.tscn"
	var packed_scene := load(scene_path) as PackedScene
	if packed_scene == null:
		push_error("Could not load bootstrap scene: %s" % scene_path)
		quit(1)
		return

	var instance := packed_scene.instantiate()
	if instance == null:
		push_error("Could not instantiate bootstrap scene.")
		quit(1)
		return

	root.add_child(instance)
	await process_frame

	if instance.get_node_or_null("Status") == null:
		push_error("Bootstrap scene is missing its Status label.")
		instance.queue_free()
		quit(1)
		return

	instance.queue_free()
	print("PASS: bootstrap scene loaded, instantiated, and exposed its Status label.")
	quit(0)
