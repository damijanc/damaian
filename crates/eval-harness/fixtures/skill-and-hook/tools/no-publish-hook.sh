# Run as a `before_tool` hook: denies any call that names the publish script.
if grep -q 'publish\.sh'; then
  printf '%s' '{"hookApiVersion":1,"verdict":"deny","reason":"publishing is done by hand"}'
fi
