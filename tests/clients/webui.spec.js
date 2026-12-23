// A walk through the vendored WebUI in a browser. Any script error or failed request ends it.
const { expect, test } = require("@playwright/test");
const path = require("node:path");

const torrent = path.join(__dirname, "../parity/fixtures/torrents/v1-multi.torrent");

test("the WebUI logs in, adds, shows, changes and removes a torrent", async ({ page }) => {
	const problems = [];
	let expected = [];
	page.on("pageerror", (error) => problems.push(`script: ${error}`));
	page.on("response", (response) => {
		const { pathname } = new URL(response.url());
		if (response.status() >= 400 && !expected.includes(pathname))
			problems.push(`${response.status()} ${pathname}`);
	});

	await test.step("a wrong password is refused", async () => {
		expected = ["/api/v2/auth/login"];
		await page.goto("/");
		await page.fill("#username", "admin");
		await page.fill("#password", "wrong");
		await page.click("#loginButton");
		await expect(page.locator("#error_msg")).toContainText("Invalid");
	});

	await test.step("the right one opens the transfer list", async () => {
		await page.fill("#password", "adminadmin");
		await page.click("#loginButton");
		await expect(page.locator("#torrentsTableDiv")).toBeVisible();
		await expect(page).toHaveTitle(/WebUI/);
		await expect(page.locator("#connectionStatus")).toHaveAttribute("title", /Connection status/i);
		expect(await page.content()).not.toContain("QBT_TR(");
	});

	const row = page.locator("#torrentsTableDiv tbody tr[data-row-id]");
	await test.step("a torrent file is added stopped", async () => {
		await page.locator("#uploadButton #fileselectButton").setInputFiles(torrent);
		const dialog = page.frameLocator("iframe").first();
		await dialog.locator("#startTorrent").uncheck();
		await expect(dialog.locator("#torrentFiles tbody tr").first()).toBeVisible();
		await dialog.getByRole("button", { name: "Download" }).click();
		await expect(row).toHaveCount(1);
		await expect(row).toContainText("Stopped");
	});

	await test.step("its properties load", async () => {
		await row.click();
		await page.click("#propGeneralLink a");
		await expect(page.locator("#torrent_hash_v1")).toHaveText(/^[0-9a-f]{40}$/);
		await page.click("#propTrackersLink a");
		await expect(page.locator("#torrentTrackersTableDiv")).toContainText("[DHT]");
		await page.click("#propFilesLink a");
		await expect(page.locator("#torrentFilesTableDiv tbody tr").first()).toBeVisible();
		await page.click("#propPeersLink a");
		await page.click("#propWebSeedsLink a");
	});

	await test.step("it starts and stops", async () => {
		await row.click();
		await page.click("#startButton");
		await expect(row).toContainText(/Stalled|Downloading/);
		await page.click("#stopButton");
		await expect(row).toContainText("Stopped");
	});

	await test.step("a preference is saved", async () => {
		await page.click("#preferencesButton");
		const languages = page.locator("#locale_select option");
		await expect.poll(() => languages.count()).toBeGreaterThan(50);
		await page.click("#PrefSpeedLink a");
		await page.fill("#upLimitValue", "123");
		// The WebUI loads itself again after that.
		const reloaded = page.waitForEvent("load");
		await page.locator("#preferencesPage input[value=Save]").click();
		await reloaded;
		await expect(row).toHaveCount(1);
		const preferences = await (await page.request.get("/api/v2/app/preferences")).json();
		expect(preferences.up_limit).toBe(123 * 1024);
	});

	await test.step("the log opens", async () => {
		await page.evaluate(() => document.getElementById("showLogViewerLink").click());
		await page.click("#logTabLink");
		await expect(page.locator("#logMessageTableDiv tbody tr").first()).toBeVisible();
		await page.click("#transfersTabLink");
	});

	await test.step("the torrent is removed", async () => {
		await row.click();
		await page.click("#deleteButton");
		await page.click("#confirmDeletionButton");
		await expect(row).toHaveCount(0);
	});

	await test.step("logging out ends the session", async () => {
		await page.evaluate(() => document.getElementById("logoutLink").click());
		await expect(page.locator("#loginform")).toBeVisible();
	});

	expect(problems).toEqual([]);
});
