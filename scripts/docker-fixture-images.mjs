import { execFileSync } from 'node:child_process';
import { resolve } from 'node:path';

const images = new Map();

export function fixtureImage(image) {
  if (!process.env.GITHUB_ACTIONS) return image;
  if (!images.has(image)) {
    const reference = execFileSync('bash', [resolve(import.meta.dirname, 'pull-ci-image.sh'), image], {
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'inherit'],
    }).trim();
    images.set(image, reference);
  }
  return images.get(image);
}

// Pull the fixture's base images before Playwright starts its server. A
// registry outage can then fall back to another registry without retrying
// a build, a command under measurement or any of the tests.
export function fixtureDockerfile(text) {
  return text.replace(/^FROM ([\w.-]+:[\w.-]+)/gm, (_, image) => `FROM ${fixtureImage(image)}`);
}
