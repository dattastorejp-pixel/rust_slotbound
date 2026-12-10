extends Control

## First playable presentation slice: original Slotbound main menu and selection flow.
## The legacy LÖVE implementation remains untouched under /game.

const BACKGROUND: Texture2D = preload("res://assets/mainmenu/main.png")
const LOGO: Texture2D = preload("res://assets/mainmenu/logo.png")
const MENU_PANEL: Texture2D = preload("res://assets/mainmenu/menubuttonbackground.png")
const PLAY_LABEL: Texture2D = preload("res://assets/mainmenu/playbutton.png")
const OPTIONS_LABEL: Texture2D = preload("res://assets/mainmenu/optionbutton.png")
const QUIT_LABEL: Texture2D = preload("res://assets/mainmenu/quitbutton.png")
const GAME_BACKGROUND: Texture2D = preload("res://assets/battlefield/main_background.png")
const PAPER_PANEL: Texture2D = preload("res://assets/battlefield/paper_panel.png")
const PAPER_PANEL_FRONT: Texture2D = preload("res://assets/battlefield/paper_panel_front.png")
const SLOT_MACHINE: Texture2D = preload("res://assets/battlefield/slot_machine.png")
const SLOT_LEFT: Texture2D = preload("res://assets/battlefield/slot_left.png")
const SLOT_ROPE: Texture2D = preload("res://assets/battlefield/slot_rope.png")
const SLOT_SHADOW: Texture2D = preload("res://assets/battlefield/slot_shadow.png")
const WAVE_COUNTER: Texture2D = preload("res://assets/battlefield/wave_counter.png")
const DRAG_CONTROLLER_SCRIPT: Script = preload("res://scripts/unit_drag_controller.gd")
const STONE_SLOT: Texture2D = preload("res://assets/mainmenu/stoneslot.png")
const MACHINE_NUDGE: Texture2D = preload("res://assets/mainmenu/card_nudge.png")
const MACHINE_BLAST: Texture2D = preload("res://assets/mainmenu/card_blast.png")
const MODE_CAMPAIGN: Texture2D = preload("res://assets/mainmenu/card_campaign.png")
const MODE_ENDLESS: Texture2D = preload("res://assets/mainmenu/card_endless.png")

var current_screen: String = "main"
var selected_machine: String = ""
var screen_root: Control
var status_label: Label


func _ready() -> void:
	_build_main_menu()


func _input(event: InputEvent) -> void:
	# TextureButtons opt out of GUI hit-testing and use one explicit tap path.
	# This avoids touch/mouse emulation dispatching the same action twice.
	if event is InputEventScreenTouch and not event.pressed:
		if _dispatch_texture_button_tap(event.position):
			get_viewport().set_input_as_handled()
	elif event is InputEventMouseButton and event.button_index == MOUSE_BUTTON_LEFT and not event.pressed:
		if _dispatch_texture_button_tap(event.position):
			get_viewport().set_input_as_handled()


func _dispatch_texture_button_tap(viewport_position: Vector2) -> bool:
	if not is_instance_valid(screen_root):
		return false
	var local_position := screen_root.make_canvas_position_local(viewport_position)
	for child in screen_root.get_children():
		if child is TextureButton and child.visible:
			var hit_rect := Rect2(child.position, child.size)
			if hit_rect.has_point(local_position):
				child.pressed.emit()
				return true
	return false


func _clear_screen() -> void:
	if is_instance_valid(screen_root):
		remove_child(screen_root)
		screen_root.queue_free()
	screen_root = Control.new()
	screen_root.name = "Screen"
	screen_root.set_anchors_and_offsets_preset(Control.PRESET_FULL_RECT)
	add_child(screen_root)
	status_label = null


func _add_background() -> void:
	var background := TextureRect.new()
	background.name = "OriginalBackground"
	background.texture = BACKGROUND
	background.set_anchors_and_offsets_preset(Control.PRESET_FULL_RECT)
	background.expand_mode = TextureRect.EXPAND_IGNORE_SIZE
	background.stretch_mode = TextureRect.STRETCH_KEEP_ASPECT_COVERED
	background.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
	background.mouse_filter = Control.MOUSE_FILTER_IGNORE
	screen_root.add_child(background)


func _add_logo() -> void:
	var logo := TextureRect.new()
	logo.name = "SlotboundLogo"
	logo.texture = LOGO
	logo.position = Vector2(400, 54)
	logo.size = Vector2(480, 180)
	logo.expand_mode = TextureRect.EXPAND_IGNORE_SIZE
	logo.stretch_mode = TextureRect.STRETCH_KEEP_ASPECT
	logo.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
	logo.mouse_filter = Control.MOUSE_FILTER_IGNORE
	screen_root.add_child(logo)


func _add_fullscreen_layer(node_name: String, texture: Texture2D) -> void:
	var layer := TextureRect.new()
	layer.name = node_name
	layer.texture = texture
	layer.set_anchors_and_offsets_preset(Control.PRESET_FULL_RECT)
	layer.expand_mode = TextureRect.EXPAND_IGNORE_SIZE
	layer.stretch_mode = TextureRect.STRETCH_SCALE
	layer.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
	layer.mouse_filter = Control.MOUSE_FILTER_IGNORE
	screen_root.add_child(layer)


func _add_title(value: String, y: float = 28.0) -> void:
	var title := Label.new()
	title.name = "ScreenTitle"
	title.text = value
	title.position = Vector2(0, y)
	title.size = Vector2(1280, 58)
	title.horizontal_alignment = HORIZONTAL_ALIGNMENT_CENTER
	title.vertical_alignment = VERTICAL_ALIGNMENT_CENTER
	title.add_theme_font_size_override("font_size", 34)
	title.add_theme_color_override("font_color", Color(0.97, 0.88, 0.72))
	title.add_theme_color_override("font_outline_color", Color(0.12, 0.08, 0.15))
	title.add_theme_constant_override("outline_size", 5)
	title.mouse_filter = Control.MOUSE_FILTER_IGNORE
	screen_root.add_child(title)


func _add_status(value: String = " ") -> void:
	if is_instance_valid(status_label):
		status_label.text = value
		return
	status_label = Label.new()
	status_label.name = "Status"
	status_label.text = value
	status_label.position = Vector2(24, 680)
	status_label.size = Vector2(1232, 28)
	status_label.horizontal_alignment = HORIZONTAL_ALIGNMENT_CENTER
	status_label.add_theme_font_size_override("font_size", 16)
	status_label.add_theme_color_override("font_color", Color(0.94, 0.88, 0.78))
	status_label.add_theme_color_override("font_outline_color", Color(0.1, 0.07, 0.12))
	status_label.add_theme_constant_override("outline_size", 3)
	status_label.mouse_filter = Control.MOUSE_FILTER_IGNORE
	screen_root.add_child(status_label)


func _make_panel_button(node_name: String, label_texture: Texture2D, at: Vector2, dimensions: Vector2, callback: Callable) -> TextureButton:
	var button := TextureButton.new()
	button.name = node_name
	button.texture_normal = MENU_PANEL
	button.texture_hover = MENU_PANEL
	button.texture_pressed = MENU_PANEL
	button.stretch_mode = TextureButton.STRETCH_SCALE
	button.position = at
	button.size = dimensions
	button.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
	# Route taps through the root input handler on Android; TextureButton GUI hit-testing
	# can be unreliable after canvas scaling on some device aspect ratios.
	button.mouse_filter = Control.MOUSE_FILTER_IGNORE
	button.pressed.connect(callback)
	screen_root.add_child(button)

	var label := TextureRect.new()
	label.texture = label_texture
	label.expand_mode = TextureRect.EXPAND_IGNORE_SIZE
	label.stretch_mode = TextureRect.STRETCH_KEEP_ASPECT
	label.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
	label.size = Vector2(dimensions.x * 0.68, dimensions.y * 0.48)
	label.position = (dimensions - label.size) * 0.5
	label.mouse_filter = Control.MOUSE_FILTER_IGNORE
	button.add_child(label)
	return button


func _make_choice_button(node_name: String, texture: Texture2D, label_text: String, at: Vector2, dimensions: Vector2, callback: Callable) -> TextureButton:
	var button := TextureButton.new()
	button.name = node_name
	button.texture_normal = texture
	button.texture_hover = texture
	button.texture_pressed = texture
	button.stretch_mode = TextureButton.STRETCH_KEEP_ASPECT_CENTERED
	button.position = at
	button.size = dimensions
	button.texture_filter = CanvasItem.TEXTURE_FILTER_NEAREST
	button.pressed.connect(callback)
	screen_root.add_child(button)

	var label := Label.new()
	label.text = label_text
	label.position = Vector2(0, dimensions.y - 54)
	label.size = Vector2(dimensions.x, 44)
	label.horizontal_alignment = HORIZONTAL_ALIGNMENT_CENTER
	label.vertical_alignment = VERTICAL_ALIGNMENT_CENTER
	label.add_theme_font_size_override("font_size", 24)
	label.add_theme_color_override("font_color", Color(1.0, 0.91, 0.75))
	label.add_theme_color_override("font_outline_color", Color(0.12, 0.08, 0.15))
	label.add_theme_constant_override("outline_size", 4)
	label.mouse_filter = Control.MOUSE_FILTER_IGNORE
	button.add_child(label)
	return button


func _make_back_button() -> void:
	var back := Button.new()
	back.name = "BackButton"
	back.text = "‹  BACK"
	back.position = Vector2(34, 34)
	back.size = Vector2(150, 58)
	back.add_theme_font_size_override("font_size", 22)
	back.pressed.connect(_build_main_menu)
	screen_root.add_child(back)


func _build_main_menu() -> void:
	current_screen = "main"
	selected_machine = ""
	_clear_screen()
	_add_background()
	_add_logo()
	_make_panel_button("PlayButton", PLAY_LABEL, Vector2(884, 302), Vector2(260, 104), _build_machine_select)
	_make_panel_button("OptionsButton", OPTIONS_LABEL, Vector2(884, 426), Vector2(260, 104), _show_options)
	_make_panel_button("QuitButton", QUIT_LABEL, Vector2(884, 550), Vector2(260, 104), _quit_game)
	_add_status()


func _build_machine_select() -> void:
	current_screen = "machine_select"
	_clear_screen()
	_add_background()
	_add_title("SELECT MACHINE", 34)
	_make_back_button()
	_make_choice_button("MachineNudgeButton", MACHINE_NUDGE, "NUDGE", Vector2(230, 190), Vector2(350, 360), _select_nudge)
	_make_choice_button("MachineBlastButton", MACHINE_BLAST, "BLAST", Vector2(700, 190), Vector2(350, 360), _select_blast)
	_add_status("Choose a slot machine to continue.")


func _select_nudge() -> void:
	selected_machine = "nudge"
	_build_mode_select()


func _select_blast() -> void:
	selected_machine = "blast"
	_build_mode_select()


func _build_mode_select() -> void:
	current_screen = "mode_select"
	_clear_screen()
	_add_background()
	_add_title("SELECT MODE", 34)
	_make_back_button()
	_make_choice_button("CampaignButton", MODE_CAMPAIGN, "CAMPAIGN", Vector2(160, 190), Vector2(440, 360), _select_campaign)
	_make_choice_button("EndlessButton", MODE_ENDLESS, "ENDLESS", Vector2(680, 190), Vector2(440, 360), _select_endless)
	_add_status("Machine: %s" % selected_machine.to_upper())


func _select_campaign() -> void:
	_build_battlefield_preview("CAMPAIGN")


func _select_endless() -> void:
	_build_battlefield_preview("ENDLESS")


func _build_battlefield_preview(mode_name: String) -> void:
	current_screen = "battlefield_preview"
	_clear_screen()
	_add_fullscreen_layer("GameBackground", GAME_BACKGROUND)
	_add_fullscreen_layer("PaperPanel", PAPER_PANEL)
	_add_fullscreen_layer("SlotCabinet", SLOT_MACHINE)
	_add_fullscreen_layer("SlotRope", SLOT_ROPE)
	_add_fullscreen_layer("SlotLeftOverlay", SLOT_LEFT)
	_add_fullscreen_layer("SlotShadow", SLOT_SHADOW)
	_add_fullscreen_layer("PaperPanelFront", PAPER_PANEL_FRONT)
	_add_fullscreen_layer("WaveCounterArt", WAVE_COUNTER)

	var drag_controller := Node.new()
	drag_controller.name = "UnitDragController"
	drag_controller.set_script(DRAG_CONTROLLER_SCRIPT)
	screen_root.add_child(drag_controller)

	var back := Button.new()
	back.name = "BackToModesButton"
	back.text = "‹  BACK"
	back.position = Vector2(24, 18)
	back.size = Vector2(144, 54)
	back.add_theme_font_size_override("font_size", 20)
	back.pressed.connect(_build_mode_select)
	screen_root.add_child(back)
	var drag_test := Button.new()
	drag_test.name = "DragInputTestButton"
	drag_test.text = "DRAG INPUT TEST"
	drag_test.position = Vector2(1000, 610)
	drag_test.size = Vector2(240, 52)
	drag_test.pressed.connect(func(): get_tree().change_scene_to_file("res://scenes/drag_input_test.tscn"))
	screen_root.add_child(drag_test)
	_add_status("%s — original battlefield artwork loaded; gameplay systems are not wired yet." % mode_name)


func _show_options() -> void:
	if status_label:
		status_label.text = "OPTIONS — audio, language and display settings are queued for migration."


func _quit_game() -> void:
	get_tree().quit()
