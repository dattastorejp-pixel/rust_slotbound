extends Node
class_name UnitDragController

## One canonical drag lifecycle for mouse OR touch input.
## Merge eligibility and state mutation belong to the battlefield resolver.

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
