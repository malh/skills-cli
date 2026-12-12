local cmd = require("cmd")
local json = require("json")

local function load_repo_lookup()
	local by_target = {}
	local ok, output = pcall(cmd.exec, "skills list --json")
	if not ok or not output or output == "" then
		return by_target
	end
	local decoded_ok, data = pcall(json.decode, output)
	if decoded_ok and data and data.repos then
		for _, repo in ipairs(data.repos) do
			if repo.repo then
				by_target[repo.repo] = repo.repo
				if repo.source then
					by_target[repo.source] = repo.repo
				end
			end
		end
	end
	return by_target
end

function PLUGIN:PackageUpgrade(ctx)
	local lookup = nil
	for _, pkg in ipairs(ctx.packages) do
		if ctx.dry_run then
			print("would upgrade " .. pkg.name)
		elseif not pkg.version then
			lookup = lookup or load_repo_lookup()
			local repo_name = lookup[pkg.name]
			if repo_name then
				cmd.exec('skills update "$SKILL_REPO"', {
					env = { SKILL_REPO = repo_name },
				})
			end
		end
	end
end
