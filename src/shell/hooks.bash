# Loaded by El-Terminal in the shells it starts, in place of ~/.bashrc (which
# it runs first). Reports when a command starts and how it ended, so the line
# under a command can show its time and result. Turn it off in Settings →
# Terminal → Command time and result.
[ -f ~/.bashrc ] && . ~/.bashrc

__el_ran='' __el_any=x
__el_terminal_done() {
    local status=$?
    [ -n "$__el_ran" ] && builtin printf '\e]133;D;%s;aid=el-terminal\a' "$status"
    __el_ran=''
    return "$status"
}
# First, so it sees the command's own status, and passes it on to the rest.
PROMPT_COMMAND="__el_terminal_done${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
# Printed only when a command really runs, not for an empty line.
PS0="${PS0-}"'${__el_any:$((__el_ran=1)):0}\e]133;C;aid=el-terminal\a'
# A shell started from this one doesn't have the function above.
export -n PROMPT_COMMAND PS0
