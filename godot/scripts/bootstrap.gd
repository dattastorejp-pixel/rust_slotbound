extends Control

## Temporary entry point for the Godot rewrite.
## Gameplay systems and original presentation will be added in separate scenes.

func _ready() -> void:
	get_viewport().content_scale_mode = Window.CONTENT_SCALE_MODE_CANVAS_ITEMS
	print("Slotbound Godot rebuild booted.")
