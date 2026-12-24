[[ $- != *i* ]] && return

PROMPT_DIRTRIM=0
PROMPT_COMMAND='history -a'
PS1='\[\e[34m\][\w]\[\e[0m\] '

[[ $SHLVL -gt 1 || $NO_FETCH ]] || (. ~/.local/bin/fetch)

shopt -s histappend

alias bt='bluetui'
alias top='btop'

[[ $WAYLAND_DISPLAY || $(tty) != /dev/tty1 ]] || exec ~/.local/bin/dwl-session
