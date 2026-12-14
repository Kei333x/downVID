import { describe, expect, it } from "vitest";
import { cookieDomain, domainOfUrl, formatSavedAt, loginSiteFor, normalizeSite } from "./domain";

describe("loginSiteFor", () => {
  it("uses the extractor when it is known", () => {
    expect(loginSiteFor("youtube", "https://youtu.be/abc")).toBe("youtube.com");
    expect(loginSiteFor("youtube:tab", "https://youtu.be/abc")).toBe("youtube.com");
    expect(loginSiteFor("twitter", "https://twitter.com/a/status/1")).toBe("x.com");
  });

  it("without an extractor it resolves the domain aliases", () => {
    expect(loginSiteFor(null, "https://youtu.be/abc")).toBe("youtube.com");
    expect(loginSiteFor(undefined, "https://www.youtube-nocookie.com/embed/x")).toBe("youtube.com");
    expect(loginSiteFor(null, "https://fb.watch/xyz/")).toBe("facebook.com");
    expect(loginSiteFor(null, "https://twitter.com/a")).toBe("x.com");
    expect(loginSiteFor(null, "https://x.com/a")).toBe("x.com");
    expect(loginSiteFor(null, "https://redd.it/abc")).toBe("reddit.com");
    expect(loginSiteFor("generic", "https://video.example.org/v")).toBe("example.org");
  });

  it("invalid URL: no site", () => {
    expect(loginSiteFor(null, "not a url")).toBeNull();
  });
});

describe("cookieDomain", () => {
  it("takes the last two labels", () => {
    expect(cookieDomain("www.youtube.com")).toBe("youtube.com");
    expect(cookieDomain("m.music.youtube.com")).toBe("youtube.com");
    expect(cookieDomain("vimeo.com")).toBe("vimeo.com");
  });

  it("takes three for co.uk and similar", () => {
    expect(cookieDomain("www.bbc.co.uk")).toBe("bbc.co.uk");
    expect(cookieDomain("shop.example.com.au")).toBe("example.com.au");
  });

  it("leaves IPs and dotless hosts unchanged", () => {
    expect(cookieDomain("192.168.1.10")).toBe("192.168.1.10");
    expect(cookieDomain("localhost")).toBe("localhost");
  });
});

describe("domainOfUrl", () => {
  it("derives the domain from the URL", () => {
    expect(domainOfUrl("https://www.instagram.com/p/abc/")).toBe("instagram.com");
    expect(domainOfUrl("https://www.bbc.co.uk/iplayer")).toBe("bbc.co.uk");
  });

  it("returns null if the URL is invalid", () => {
    expect(domainOfUrl("not a url")).toBeNull();
  });
});

describe("normalizeSite", () => {
  it("adds https:// if the scheme is missing", () => {
    expect(normalizeSite("youtube.com")).toBe("https://youtube.com/");
    expect(normalizeSite("  www.youtube.com ")).toBe("https://www.youtube.com/");
  });

  it("accepts a full URL", () => {
    expect(normalizeSite("https://vimeo.com/login")).toBe("https://vimeo.com/login");
  });

  it("rejects invalid values", () => {
    expect(normalizeSite("")).toBeNull();
    expect(normalizeSite("two words")).toBeNull();
    expect(normalizeSite("localhost")).toBeNull();
    expect(normalizeSite("ftp://example.com")).toBeNull();
  });
});

describe("formatSavedAt", () => {
  const now = Date.UTC(2026, 0, 10, 12);
  it("expresses the date in relative form, in English and Italian", () => {
    expect(formatSavedAt(now - 3 * 86_400_000, now, "en")).toBe("3 days ago");
    expect(formatSavedAt(now - 2 * 3_600_000, now, "it")).toBe("2 ore fa");
  });

  it("without a date it shows a dash", () => {
    expect(formatSavedAt(null, now, "en")).toBe("–");
  });
});
