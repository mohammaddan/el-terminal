# Loaded by El-Terminal in the shells it starts, after your config. Reports
# which command starts and how it ended, so the line under a command can show
# its time and result, and Save Command knows what you typed. Turn it off in
# Settings → Terminal → Command time and result.
function __el_terminal_start --on-event fish_preexec
    # Commands with line breaks are left out, and so are very long ones.
    if test (string length -- "$argv[1]") -le 1000; and not string match -qr '[[:cntrl:]]' -- "$argv[1]"
        printf '\e]133;C;cmd=%s;aid=el-terminal\a' "$argv[1]"
    else
        printf '\e]133;C;aid=el-terminal\a'
    end
end
function __el_terminal_done --on-event fish_postexec
    set -l code $status
    printf '\e]133;D;%s;aid=el-terminal\a' $code
end
