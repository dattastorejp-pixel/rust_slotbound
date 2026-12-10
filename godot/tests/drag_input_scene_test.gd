extends SceneTree

func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var packed := load("res://scenes/drag_input_test.tscn") as PackedScene
	if packed == null:
		push_error("Could not load drag input QA scene.")
		quit(1)
		return
	var board = packed.instantiate()
	root.add_child(board)
	await process_frame

	var units: Dictionary = board.get("unit_nodes")
	if units.size() != 2 or board.get_node_or_null("UnitDragController") == null:
		push_error("QA scene did not create both unit cards and the controller.")
		quit(1)
		return

	var source: Control = units["unit_a"]
	var target: Control = units["unit_b"]
	board.call("_on_pointer_pressed", source.get_global_rect().get_center(), 0)
	if board.get("active_source") != "unit_a":
		push_error("QA scene did not begin dragging the source unit.")
		quit(1)
		return
	board.call("_on_pointer_moved", target.get_global_rect().get_center(), 0)
	board.call("_on_pointer_released", target.get_global_rect().get_center(), 0)
	await process_frame

	var controller = board.get_node("UnitDragController")
	var status := str(board.get_node("Status").get("text"))
	if controller.drag_state != 0 or not str(board.get("active_source")).is_empty():
		push_error("QA scene did not clean up after release.")
		quit(1)
		return
	if not status.contains("Drop delivered once"):
		push_error("QA scene did not deliver the drop to the resolver.")
		quit(1)
		return

	board.queue_free()
	print("PASS: drag QA scene routes a unit drop once and restores drag state.")
	quit(0)
