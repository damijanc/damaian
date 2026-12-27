# Damaian's zsh integration (spec 123). Damaian writes this file as `.zshenv`
# into a private folder and starts zsh with ZDOTDIR pointing there. The user's
# own files are loaded as usual and are never changed.
#
# The functions come first, so that no alias of the user can change them.

_damaian_preexec() {
  builtin print -rn -- $'\e]133;C;k=@NONCE@\a' 2>/dev/null >/dev/tty
}

_damaian_precmd() {
  # First, because every other command replaces it.
  builtin local exit_code=$?
  # Bytes, not characters: the folder is escaped byte by byte.
  builtin emulate -L zsh -o no_multibyte
  builtin local folder= byte hex
  for byte in ${(s::)PWD}; do
    if [[ $byte == [A-Za-z0-9/._~-] ]]; then
      folder+=$byte
    else
      builtin printf -v hex '%%%02X' $(( #byte & 255 ))
      folder+=$hex
    fi
  done
  builtin print -rn -- $'\e]133;D;'$exit_code$';k=@NONCE@\a\e]7;k=@NONCE@;file://'$folder$'\a' \
    2>/dev/null >/dev/tty

  # Once, at the first prompt, when the user's files have set up their keys.
  if (( ! ${+widgets[_damaian_push_input]} )); then
    builtin zle -N _damaian_push_input
    builtin bindkey -M emacs '\e[9001~' _damaian_push_input
    builtin bindkey -M viins '\e[9001~' _damaian_push_input
    builtin bindkey -M vicmd '\e[9001~' _damaian_push_input
  fi
}

# Puts half-typed text aside until the next prompt. What follows is a command to
# type, so vi's command mode has to be left as well.
_damaian_push_input() {
  builtin zle .push-input
  builtin zle -K main
}

if (( ${+DAMAIAN_USER_ZDOTDIR} )); then
  export ZDOTDIR=$DAMAIAN_USER_ZDOTDIR
  unset DAMAIAN_USER_ZDOTDIR
else
  unset ZDOTDIR
fi

if [[ -r ${ZDOTDIR:-$HOME}/.zshenv ]]; then
  builtin source "${ZDOTDIR:-$HOME}/.zshenv"
fi

if [[ -o interactive ]]; then
  builtin typeset -ga precmd_functions preexec_functions
  precmd_functions=(_damaian_precmd "${precmd_functions[@]}")
  preexec_functions=(_damaian_preexec "${preexec_functions[@]}")
fi
