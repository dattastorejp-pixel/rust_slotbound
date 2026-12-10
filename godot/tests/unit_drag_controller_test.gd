extends SceneTree

## Regression tests for the shared drag lifecycle.
## Run with: godot --headless --path godot --script res://tests/unit_drag_controller_test.gd

func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var controller_script := load("res://scripts/unit_drag_controller.gd") as Script
	if controller_script == null:
		push_error("Could not load UnitDragController.")
		quit(1)
		return

	var controller = controller_script.new()
	root.add_child(controller)
	var drops: Array = []
	var finished: Array = []
	var cancelled: Array = []
	controller.drop_requested.connect(func(source: String, target: String): drops.append([source, target]))
	controller.drag_finished.connect(func(source: String, target: String): finished.append([source, target]))
	controller.drag_cancelled.connect(func(source: String): cancelled.append(source))

	# Mobile accepts native touch events and ignores synthetic mouse events.
	var touch := InputEventScreenTouch.new()
	var mouse := InputEventMouseButton.new()
	if not controller_script.accepts_pointer_event(touch, true) or controller_script.accepts_pointer_event(mouse, true):
		push_error("Mobile pointer filtering would double-dispatch touch as mouse.")
		quit(1)
		return
	if not controller_script.accepts_pointer_event(mouse, false) or controller_script.accepts_pointer_event(touch, false):
		push_error("Desktop pointer filtering accepted the wrong input stream.")
		quit(1)
		return

	# A second begin while dragging must not replace the active source.
extends SceneTree

## Regression tests for the shared drag lifecycle.
## Run with: godot --headless --path godot --script res://tests/unit_drag_controller_test.gd

func _initialize() -> void:
	call_deferred("_run")


func _run() -> void:
	var controller_script := load("res://scripts/unit_drag_controller.gd") as Script
	if controller_script == null:
		push_error("Could not load UnitDragController.")
		quit(1)
		return

	var controller = controller_script.new()
	root.add_child(controller)
	var drops: Array = []
	var finished: Array = []
	var cancelled: Array = []
	controller.drop_requested.connect(func(source: String, target: String): drops.append([source, target]))
	controller.drag_finished.connect(func(source: String, target: String): finished.append([source, target]))
	controller.drag_cancelled.connect(func(source: String): cancelled.append(source))

	# Mobile accepts native touch events and ignores synthetic mouse events.\n\tvar touch := InputEventScreenTouch.new()\n\tvar mouse := InputEventMouseButton.new()\n\tif not controller_script.accepts_pointer_event(touch, true) or controller_script.accepts_pointer_event(mouse, true):\n\t\tpush_error("Mobile pointer filtering would double-dispatch touch as mouse.")\n\t\tquit(1)\n\t\treturn\n\tif not controller_script.accepts_pointer_event(mouse, false) or controller_script.accepts_pointer_event(touch, false):\n\t\tpush_error("Desktop pointer filtering accepted the wrong input stream.")\n\t\tquit(1)\n\t\treturn\n\n\t# A second begin while dragging must not replace the active source.
	if not controller.begin_drag("unit_a", 101) or controller.begin_drag("unit_b", 102):
		push_error("Drag start exclusivity failed.")
		quit(1)
		return
	if not controller.finish_drag("unit_b"):
		push_error("Valid release did not finish.")
		quit(1)
		return
	if controller.finish_drag("unit_b") or drops.size() != 1 or finished.size() != 1:
		push_error("Duplicate release was not suppressed.")
		quit(1)
		return
	if controller.drag_state != controller_script.DragState.IDLE or not controller.source_id.is_empty():
		push_error("Release did not clear drag state.")
		quit(1)
		return

	# A self-drop is delivered once to the resolver; the resolver owns eligibility.
	if not controller.begin_drag("unit_c", 103) or not controller.finish_drag("unit_c"):
		push_error("Self-drop lifecycle did not complete.")
		quit(1)
		return
	if drops.size() != 2:
		push_error("Self-drop was duplicated or lost.")
		quit(1)
		return

	# Cancel must clear the source and make later release a no-op.
	if not controller.begin_drag("unit_d", 104) or not controller.cancel_drag():
		push_error("Drag cancellation failed.")
		quit(1)
		return
	if controller.finish_drag("unit_x") or cancelled.size() != 1 or controller.drag_state != controller_script.DragState.IDLE:
		push_error("Cancelled drag was not safely cleared.")
		quit(1)
		return

	controller.queue_free()
	print("PASS: drag lifecycle rejects overlap, suppresses duplicate release, and cleans up cancellation.")
	quit(0)
