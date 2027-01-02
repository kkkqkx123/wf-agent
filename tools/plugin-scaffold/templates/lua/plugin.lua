plugin = {}

function plugin.on_load(ctx)
  plugin.config = ctx.config or {}
end

function plugin.register_contributions()
  return {
    tool_types = {
      echo = {
        execute = function(ctx)
          return { result = { echo = ctx.args, config = ctx.config } }
        end,
      },
    },
    tools = {
      {
        id = "echo",
        name = "echo",
        description = "Echo tool arguments back to the caller",
        parameters = { type = "object" },
      },
    },
  }
end
