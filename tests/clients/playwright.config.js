module.exports = {
	testMatch: "webui.spec.js",
	// One server and one profile: the steps build on each other.
	workers: 1,
	timeout: 60000,
	use: { baseURL: `http://127.0.0.1:${process.env.PORT}`, locale: "en-US" },
};
