local cmd = require("cmd")
local json = require("json")

local function is_repo_healthy(repo)
	if repo.unlocked then
		return false
	end
	if not repo.skills or #repo.skills == 0 then
		return false
	end
	for _, s in ipairs(repo.skills) do
		if s.health ~= "ok" then
			return false
		end
	end
	return true
end

local function list_repos()
	local ok, output = pcall(cmd.exec, "skills list --json")
	if not ok or not output or output == "" then
		return nil
	end
	local decoded_ok, data = pcall(json.decode, output)
	if not decoded_ok or not data then
		return nil
	end
	return data.repos
end

local function commit_matches(locked_commit, requested_version)
	if not locked_commit or not requested_version then
		return false
	end
	if locked_commit == requested_version then
		return true
	end
	return #requested_version >= 7 and string.sub(locked_commit, 1, #requested_version) == requested_version
end

function PLUGIN:PackageInstalled(ctx)
	local repos = list_repos()

	local by_source = {}
	local by_name = {}
	if repos then
		for _, repo in ipairs(repos) do
			if repo.source then
				by_source[repo.source] = repo
			end
			if repo.repo then
				by_name[repo.repo] = repo
			end
		end
	end

	local results = {}
	for _, pkg in ipairs(ctx.packages) do
		local repo = by_source[pkg.name] or by_name[pkg.name]
		if repo and is_repo_healthy(repo) then
			local version = repo.ref or repo.lockedCommit or "latest"
			if pkg.version then
				if repo.ref == pkg.version then
					version = repo.ref
				elseif commit_matches(repo.lockedCommit, pkg.version) then
					version = pkg.version
				end
			end
			table.insert(results, {
				name = pkg.name,
				state = "installed",
				version = version,
			})
		else
			table.insert(results, {
				name = pkg.name,
				state = "missing",
			})
		end
	end

	return { packages = results }
end
