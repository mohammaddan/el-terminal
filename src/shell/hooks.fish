# Loaded by El-Terminal in the shells it starts, after your config. Reports
# when a command starts and how it ended, so the line under a command can show
# its time and result. Turn it off in Settings → Terminal → Command time and
# result.
function __el_terminal_start --on-event fish_preexec
    printf '\e]133;C;aid=el-terminal\a'
end
function __el_terminal_done --on-event fish_postexec
    set -l code $status
    printf '\e]133;D;%s;aid=el-terminal\a' $code
end
