# Loaded by El-Terminal in the shells it starts, in place of ~/.bashrc (which
# it runs first). Reports which command starts and how it ended, so the line
# under a command can show its time and result, and Save Command knows what you
# typed. Turn it off in Settings → Terminal → Command time and result.
[ -f ~/.bashrc ] && . ~/.bashrc

__el_ran='' __el_any=x
__el_terminal_done() {
    local status=$?
    [ -n "$__el_ran" ] && builtin printf '\e]133;D;%s;aid=el-terminal\a' "$status"
    __el_ran=''
    return "$status"
}
# The command as typed, from the history. Commands with line breaks are left out,
# and so are very long ones.
__el_terminal_command() {
    local HISTTIMEFORMAT='' line
    line=$(builtin history 1)
    [[ $line =~ ^\ *[0-9]+\*?\ +(.*)$ ]] || return
    line=${BASH_REMATCH[1]}
    [[ ${#line} -le 1000 && $line != *[[:cntrl:]]* ]] && builtin printf ';cmd=%s' "$line"
}
# First, so it sees the command's own status, and passes it on to the rest.
PROMPT_COMMAND="__el_terminal_done${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
# Printed only when a command really runs, not for an empty line.
PS0="${PS0-}"'${__el_any:$((__el_ran=1)):0}\e]133;C$(__el_terminal_command);aid=el-terminal\a'
# A shell started from this one doesn't have the function above.
export -n PROMPT_COMMAND PS0
