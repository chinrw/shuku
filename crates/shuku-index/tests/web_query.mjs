import { completeTerm, tagTerm } from '../../../web/src/lib/query.ts';

const namespaces = ['pages', 'read', 'READ', 'PaGeS', 'artist', 'other', 'rating', '角色'];
const prefixes = ['', '>', '<', '==', '=', '\\', '*', '?', '_', '"', '+', '-', '$', '!', '<=', '>=', '!='];
const suffixes = ['1', '0', 'LOVE', '>', '<', '刚', '02', '-3', '0000', '435654321564654321', '3.7', '_'];

for (const namespace of namespaces) {
	for (const prefix of prefixes) {
		for (const suffix of suffixes) {
			const value = prefix + suffix;
			const tag = namespace + ':' + value;
			console.log([tag, tagTerm(namespace, value), completeTerm('p', tag)].join('\t'));
		}
	}
}
