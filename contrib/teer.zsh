# teer in the zsh right prompt: `3 · 1 close` when items wait for you,
# nothing when none waits.
#
# Add to ~/.zshrc: source /path/to/contrib/teer.zsh
teer_status() {
  local line
  line=$(teer status 2>/dev/null) || return 0
  print -rn -- "${line//\%/%%}"
}
setopt prompt_subst
RPROMPT='$(teer_status)'
