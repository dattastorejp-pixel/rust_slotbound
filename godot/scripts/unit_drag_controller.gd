extends Node
class_name UnitDragController

## One canonical drag lifecycle for mouse OR touch input.
## Merge eligibility and state mutation belong to the battlefield resolver.

signal pointer_pressed(position: Vector2, pointer_id: int)
signal pointer_moved(position: Vector2, pointer_id: int)
signal pointer_released(position: Vector2, pointer_id: int)
signal drag_started(source_id: String, gesture_id: int)
signal drop_requested(source_id: String, target_id: String)
signal drag_finished(source_id: String, target_id: String)
signal drag_cancelled(source_id: String)

enum DragState { IDLE, DRAGGING, RESOLVING }

var drag_state: DragState = DragState.IDLE
var source_id: String = ""
var gesture_id: int = -1
var _release_consumed: bool = false
var _last_finished_gesture_id: int = -1
var _active_pointer_id: int = -1
var _next_gesture_id: int = 1


func begin_drag(unit_id: String, new_gesture_id: int) -> bool:
	if drag_state != DragState.IDLE:
		return false
	if unit_id.is_empty() or new_gesture_id < 0:
		return false
	if new_gesture_id == _last_finished_gesture_id:
		return false

	source_id = unit_id
	gesture_id = new_gesture_id
	_release_consumed = false
	drag_state = DragState.DRAGGING
	drag_started.emit(source_id, gesture_id)
	return true


func finish_drag(target_unit_id: String) -> bool:
	if drag_state != DragState.DRAGGING or _release_consumed:
		return false

	_release_consumed = true
	drag_state = DragState.RESOLVING
	var completed_source := source_id
	var completed_gesture := gesture_id

	# The resolver must validate the target and apply the verified merge rules.
	# Keep the source locked during this synchronous request, then always clean up.
	if not target_unit_id.is_empty():
		drop_requested.emit(completed_source, target_unit_id)

	drag_state = DragState.IDLE
	source_id = ""
	gesture_id = -1
	_release_consumed = false
	_last_finished_gesture_id = completed_gesture
	drag_finished.emit(completed_source, target_unit_id)
	return true


func cancel_drag() -> bool:
	if drag_state == DragState.IDLE:
		return false

	var cancelled_source := source_id
	var cancelled_gesture := gesture_id
	drag_state = DragState.IDLE
	source_id = ""
	gesture_id = -1
	_release_consumed = false
	_last_finished_gesture_id = cancelled_gesture
	drag_cancelled.emit(cancelled_source)
	return true


func is_dragging() -> bool:
	return drag_state == DragState.DRAGGING



static func accepts_pointer_event(event: InputEvent, mobile_mode: bool) -> bool:
	if mobile_mode:
		return event is InputEventScreenTouch or event is InputEventScreenDrag
	return event is InputEventMouseButton or event is InputEventMouseMotion


func _unhandled_input(event: InputEvent) -> void:
	var mobile_mode := OS.has_feature("mobile")
	if not accepts_pointer_event(event, mobile_mode):
		return

	if event is InputEventScreenTouch:
		if event.pressed:
			if _active_pointer_id != -1:
				return
			_active_pointer_id = event.index
			pointer_pressed.emit(event.position, event.index)
		else:
			if event.index != _active_pointer_id:
				return
			pointer_released.emit(event.position, event.index)
			_active_pointer_id = -1
		get_viewport().set_input_as_handled()
		return

	if event is InputEventScreenDrag:
		if event.index == _active_pointer_id:
			pointer_moved.emit(event.position, event.index)
			get_viewport().set_input_as_handled()
		return

	if event is InputEventMouseButton and event.button_index == MOUSE_BUTTON_LEFT:
		if event.pressed:
			if _active_pointer_id != -1:
				return
			_active_pointer_id = 0
			pointer_pressed.emit(event.position, 0)
		else:
			if _active_pointer_id != 0:
				return
			pointer_released.emit(event.position, 0)
			_active_pointer_id = -1
		get_viewport().set_input_as_handled()
		return

	if event is InputEventMouseMotion and _active_pointer_id == 0:
		pointer_moved.emit(event.position, 0)
		get_viewport().set_input_as_handled()


func _notification(what: int) -> void:
	if what == NOTIFICATION_WM_WINDOW_FOCUS_OUT:
		_active_pointer_id = -1
		cancel_drag()


func _exit_tree() -> void:
	_active_pointer_id = -1
	cancel_drag()
