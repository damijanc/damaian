# Damaian's zsh integration (spec 123). Damaian writes this file as `.zshenv`
# into a private folder and starts zsh with ZDOTDIR pointing there. The user's
# own files are loaded as usual and are never changed.
#
# The functions come first, so that no alias of the user can change them.

_damaian_preexec() {
  _damaian_restore_history_expansion
  # Bytes, not characters; cut before escaping so a long paste stays cheap.
  # Without the user's `set -x`, which would print a line for every byte.
  builtin emulate -L zsh -o no_multibyte +o xtrace
  builtin local typed=$1 truncated=0 byte hex escaped=
  if (( ${#typed} > 4096 )); then
    typed=${typed[1,4096]}
    truncated=1
  fi
  for byte in ${(s::)typed}; do
    if [[ $byte == [A-Za-z0-9/._~-] ]]; then
      escaped+=$byte
    else
      builtin printf -v hex '%%%02X' $(( #byte & 255 ))
      escaped+=$hex
    fi
  done
  builtin print -rn -- $'\e]133;C;k=@NONCE@\a\e]133;T;k=@NONCE@;'$truncated';'$escaped$'\a' 2>/dev/null >/dev/tty
}

_damaian_precmd() {
  # First, because every other command replaces it.
  builtin local exit_code=$?
  # Before the local options below, which would undo it again.
  _damaian_restore_history_expansion
  # Bytes, not characters: the folder is escaped byte by byte.
  builtin emulate -L zsh -o no_multibyte +o xtrace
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
# type, so vi's command mode has to be left as well. For that one line, `!!` and
# the like stay as they are: the user approved the text, not what an earlier
# command would make of it.
_damaian_push_input() {
  if [[ -n $BUFFER || $CONTEXT == cont ]]; then
    builtin zle .push-input
  fi
  builtin zle -K main
  # Not the option: zsh has already read it for this line. The third character
  # starts a comment and stays.
  if (( ! ${+_damaian_histchars} )); then
    builtin typeset -g _damaian_histchars=$histchars
  fi
  histchars=$'\0\0'${histchars[3]}
}

_damaian_restore_history_expansion() {
  if (( ${+_damaian_histchars} )); then
    histchars=$_damaian_histchars
    builtin unset _damaian_histchars
  fi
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
