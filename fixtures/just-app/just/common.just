# Shared by the recipes of the app.
out_dir := justfile_directory() / "build"

[private]
announce text:
    @echo "{{ BOLD }}{{ text }}{{ NORMAL }}"

# Removes what the recipes made.
clean:
    rm -rf {{ out_dir }}
