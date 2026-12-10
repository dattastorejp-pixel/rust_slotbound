# Headless menu test findings

The first full menu-navigation CI pass found that selecting a mode created a second status label instead of updating the existing one. The menu script now reuses the current status label when the screen is unchanged. The headless test checks the visible status text after Campaign is selected.

This is a regression test for the main menu selection state, not a gameplay simulation.
