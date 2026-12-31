export const REPO = 'https://github.com/StegailoDev/drain';
export const RELEASES = `${REPO}/releases`;
export const AUTHOR = { name: 'StegailoDev', url: 'https://github.com/StegailoDev' };
export const SITE = 'https://drain.stegailo.com';
export const INSTALL = {
	Linux: `curl -fsSL ${SITE}/install.sh | sh`,
	'Windows, macOS': 'cargo install drain-cli'
};
