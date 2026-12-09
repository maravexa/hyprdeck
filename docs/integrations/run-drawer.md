# Run drawer

The Classic GNOME top bar's double arrow opens HyprDeck's Run drawer. Type
an application name or several keywords to narrow the installed app list.
Use the arrows, Page Up / Page Down, or the mouse to choose a row, Enter
to launch it, and Escape to close. Ctrl+U clears the search. The drawer
never interprets the query as a shell command.

Installed apps come from the session's freedesktop application directories,
with Flatpak and Snap exports included when present. User overrides and
desktop visibility flags apply. HyprDeck launches the selected desktop
entry via GIO (`gio launch`), so the desktop entry remains responsible
for file-code expansion, terminal mode and D-Bus activation. An app without
a discoverable icon gets a simple fallback symbol.
