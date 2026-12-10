import { describe, expect, test } from "bun:test";
import {
	generateApiToken,
	hashApiToken,
	looksLikeApiToken,
} from "../src/lib/api-token";

describe("api tokens", () => {
	test("are random, prefixed and stored only as a hash", () => {
		const a = generateApiToken();
		const b = generateApiToken();
		expect(a.token).not.toBe(b.token);
		expect(a.token.startsWith("bkp_")).toBe(true);
		expect(looksLikeApiToken(a.token)).toBe(true);
		expect(a.hash).toBe(hashApiToken(a.token));
		expect(a.hash).toMatch(/^[0-9a-f]{64}$/);
		expect(a.hash).not.toContain(a.token.slice(4));
		expect(a.token.startsWith(a.prefix)).toBe(true);
		expect(a.prefix.length).toBeLessThan(a.token.length / 2);
	});

	test("malformed values are not tokens", () => {
		const { token } = generateApiToken();
		expect(looksLikeApiToken(token.slice(0, -1))).toBe(false);
		expect(looksLikeApiToken(`x${token.slice(1)}`)).toBe(false);
		expect(looksLikeApiToken(`${token} `)).toBe(false);
		expect(looksLikeApiToken("eyJhbGciOiJIUzI1NiJ9.e30.x")).toBe(false);
		expect(looksLikeApiToken("")).toBe(false);
	});
});
