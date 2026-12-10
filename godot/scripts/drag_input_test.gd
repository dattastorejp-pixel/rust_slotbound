extends Control

## Device-only input QA harness. It tests drag delivery/cleanup, not merge outcomes.
const GAME_BACKGROUND: Texture2D = preload("res://assets/battlefield/main_background.png")
const PAPER_PANEL: Texture2D = preload("res://assets/battlefield/paper_panel.png")
const SWORDMAN_ICON: Texture2D = preload("res://assets/units/swordman_normal.png")
const MAGE_ICON: Texture2D = preload("res://assets/units/mage_normal.png")
const DRAG_CONTROLLER_SCRIPT: Script = preload("res://scripts/unit_drag_controller.gd")

var drag_controller: Node
var unit_nodes: Dictionary = {}
var home_positions: Dictionary = {}
var active_source: String = ""
var active_pointer_id: int = -1
var gesture_counter: int = 0
var drag_offset: Vector2 = Vector2.ZERO
var status_label: Label


func _ready() -> void:
	mouse_filter = Control.MOUSE_FILTER_IGNORE
	_add_fullscreen_layer("GameBackground", GAME_BACKGROUND)
	_add_fullscreen_layer("PaperPanel", PAPER_PANEL)

	var title := Label.new()
	title.name = "TestTitle"
	title.text = "UNIT DRAG INPUT TEST"
	title.position = Vector2(0, 44)
	title.size = Vector2(1280, 58)
	title.horizontal_alignment = HORIZONTAL_ALIGNMENT_CENTER
	title.add_theme_font_size_override("font_size", 30)
	title.add_theme_color_override("font_color", Color(1.0, 0.9, 0.72))
	title.add_theme_color_override("font_outline_color", Color(0.12, 0.08, 0.15))
	title.add_theme_constant_override("outline_size", 4)
	title.mouse_filter = Control.MOUSE_FILTER_IGNORE
	add_child(title)

	_add_unit_card("unit_a", "SWORDSMAN", SWORDMAN_ICON, Vector2(420, 230))
	_add_unit_card("unit_b", "MAGE", MAGE_ICON, Vector2(700, 230))

	drag_controller = Node.new()
	drag_controller.name = "UnitDragController"
	drag_controller.set_script(DRAG_CONTROLLER_SCRIPT)
	add_child(drag_controller)
	drag_controller.pointer_pressed.connect(_on_pointer_pressed)
	drag_controller.pointer_moved.connect(_on_pointer_moved)
	drag_controller.pointer_released.connect(_on_pointer_released)
	drag_controller.drop_requested.connect(_on_drop_requested)
	drag_controller.drag_finished.connect(_on_drag_finished)
	drag_controller.drag_cancelled.connect(_on_drag_cancelled)

	status_label = Label.new()
	status_label.name = "Status"
	status_label.text = "Drag one unit onto the other. This QA scene does not merge units."
	status_label.position = Vector2(90, 570)
	status_label.size = Vector2(1100, 60)
	status_label.horizontal_alignment = HORIZONTAL_ALIGNMENT_CENTER
	status_label.vertical_alignment = VERTICAL_ALIGNMENT_CENTER
	status_label.add_theme_font_size_override("font_size", 20)
	status_label.add_theme_color_override("font_color", Color(1.0, 0.92, 0.78))
	status_label.add_theme_color_override("font_outline_color", Color(0.12, 0.08, 0.15))
	status_label.add_theme_constant_override("outline_size", 4)
	status_label.mouse_filter = Control.MOUSE_FILTER_IGNORE
	add_child(status_label)

	var back := Button.new()
	back.name = "BackButton"
	back.text = "‹  BACK"
	back.position = Vector2(28, 20)
	back.size = Vector2(144, 52)
	back.pressed.connect(func(): get_tree().change_scene_to_file("res://scenes/bootstrap.tscn"))
	add_child(back)


func _add_fullscreen_layer(node_name: String, texture: Texture2D) -> void:
	var layer := TextureRect.new()
	layer.name = node_name
	layer.texture = texture
	layer.set_anchors_and_offsets_preset(Control.PRESET_FULL_RECT)
	layer.expand_mode = TextureRect.EXPAND_IGNORE_SIZE
	layer.stretch_mode = TextureRect.STRETCH_SCALE
	layer.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
	layer.mouse_filter = Control.MOUSE_FILTER_IGNORE
	add_child(layer)


func _add_unit_card(unit_id: String, title: String, icon_texture: Texture2D, at: Vector2) -> void:
	var card := Panel.new()
	card.name = "UnitCard_%s" % unit_id
	card.position = at
	card.size = Vector2(170, 190)
	card.mouse_filter = Control.MOUSE_FILTER_IGNORE
	var style := StyleBoxFlat.new()
	style.bg_color = Color(0.18, 0.13, 0.2, 0.96)
	style.border_color = Color(0.78, 0.68, 0.48, 1.0)
	style.set_border_width_all(4)
	style.set_corner_radius_all(8)
	card.add_theme_stylebox_override("panel", style)
	add_child(card)

	var icon := TextureRect.new()
	icon.name = "Portrait"
	icon.texture = icon_texture
	icon.position = Vector2(37, 20)
	icon.size = Vector2(96, 110)
	icon.expand_mode = TextureRect.EXPAND_IGNORE_SIZE
	icon.stretch_mode = TextureRect.STRETCH_KEEP_ASPECT_CENTERED
	icon.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
	icon.mouse_filter = Control.MOUSE_FILTER_IGNORE
	card.add_child(icon)

	var label := Label.new()
	label.text = title
	label.position = Vector2(0, 140)
	label.size = Vector2(170, 34)
	label.horizontal_alignment = HORIZONTAL_ALIGNMENT_CENTER
	label.add_theme_font_size_override("font_size", 18)
	label.add_theme_color_override("font_color", Color(1.0, 0.91, 0.75))
	label.mouse_filter = Control.MOUSE_FILTER_IGNORE
	card.add_child(label)

	unit_nodes[unit_id] = card
	home_positions[unit_id] = at


func _on_pointer_pressed(position: Vector2, pointer_id: int) -> void:
	if not active_source.is_empty():
		return
	for unit_id in unit_nodes:
		var card: Control = unit_nodes[unit_id]
		if card.get_global_rect().has_point(position):
			gesture_counter += 1
			if drag_controller.begin_drag(unit_id, gesture_counter):
				active_source = unit_id
				active_pointer_id = pointer_id
				drag_offset = position - card.global_position
				card.z_index = 20
				status_label.text = "Dragging %s — release over the other unit." % unit_id
			return


func _on_pointer_moved(position: Vector2, pointer_id: int) -> void:
	if active_source.is_empty() or pointer_id != active_pointer_id:
		return
	var card: Control = unit_nodes[active_source]
	card.global_position = position - drag_offset


func _on_pointer_released(position: Vector2, pointer_id: int) -> void:
	if active_source.is_empty() or pointer_id != active_pointer_id:
		return
	var target_id := ""
	for unit_id in unit_nodes:
		if unit_id == active_source:
			continue
		var target: Control = unit_nodes[unit_id]
		if target.get_global_rect().has_point(position):
			target_id = unit_id
			break
	if target_id.is_empty():
		drag_controller.cancel_drag()
		status_label.text = "Drag cancelled. The source unit returned to its start position."
	else:
		drag_controller.finish_drag(target_id)


func _on_drop_requested(source_id: String, target_id: String) -> void:
	status_label.text = "Drop delivered once: %s → %s. Merge rules are intentionally not connected in this QA scene." % [source_id, target_id]


func _on_drag_finished(source_id: String, _target_id: String) -> void:
	_reset_dragged_card(source_id)


func _on_drag_cancelled(source_id: String) -> void:
	_reset_dragged_card(source_id)


func _reset_dragged_card(source_id: String) -> void:
	if unit_nodes.has(source_id):
		var card: Control = unit_nodes[source_id]
		card.position = home_positions[source_id]
		card.z_index = 0
	active_source = ""
	active_pointer_id = -1
