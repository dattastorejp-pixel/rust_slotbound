extends SceneTree

## Exercises the initial menu flow without opening a graphical window.
## Run after project import:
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

	if instance.get_node_or_null("Screen/PlayButton") == null:
		push_error("Main menu did not create its Play button.")
		instance.queue_free()
		quit(1)
		return

	if instance.get("current_screen") != "main":
		push_error("Initial screen state should be main.")
		instance.queue_free()
		quit(1)
		return

	# Exercise the same coordinate-based tap route used by Android touch.
	var play_tap := InputEventScreenTouch.new()
	play_tap.position = Vector2(1014, 354)
	play_tap.pressed = false
	instance.call("_input", play_tap)
	await process_frame
	if instance.get("current_screen") != "machine_select" or instance.get_node_or_null("Screen/MachineNudgeButton") == null:
		push_error("Play did not open machine selection.")
		instance.queue_free()
		quit(1)
		return

	instance.get_node("Screen/MachineNudgeButton").emit_signal("pressed")
	await process_frame
	if instance.get("current_screen") != "mode_select" or instance.get_node_or_null("Screen/CampaignButton") == null:
		push_error("Machine selection did not open mode selection.")
		instance.queue_free()
		quit(1)
		return

	instance.get_node("Screen/CampaignButton").emit_signal("pressed")
	await process_frame
	if instance.get("current_screen") != "battlefield_preview" or instance.get_node_or_null("Screen/SlotCabinet") == null or instance.get_node_or_null("Screen/UnitDragController") == null:
		push_error("Campaign selection did not load the battlefield shell and drag controller.")
		instance.queue_free()
		quit(1)
		return

	instance.queue_free()
	print("PASS: main menu loads and Play -> Machine -> Campaign navigation works.")
	quit(0)
