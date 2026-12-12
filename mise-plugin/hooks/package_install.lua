local cmd = require("cmd")

function PLUGIN:PackageInstall(ctx)
	for _, pkg in ipairs(ctx.packages) do
		local spec = pkg.version and (pkg.name .. "@" .. pkg.version) or pkg.name
		if ctx.dry_run then
			print("would install " .. spec)
		elseif pkg.version then
			cmd.exec('skills add "$SKILL_SOURCE" --ref "$SKILL_REF"', {
				env = {
					SKILL_SOURCE = pkg.name,
					SKILL_REF = pkg.version,
				},
			})
		else
			cmd.exec('skills add "$SKILL_SOURCE"', {
				env = {
					SKILL_SOURCE = pkg.name,
				},
			})
		end
	end
end
