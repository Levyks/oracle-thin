// Quiet on purpose: names in plain text, and colour only for what one scans for.
const theme = (name, type, c) => ({
  name,
  type,
  colors: { 'editor.background': c.back, 'editor.foreground': c.text },
  tokenColors: [
    { settings: { foreground: c.text } },
    { scope: ['comment', 'punctuation.definition.comment'], settings: { foreground: c.comment } },
    { scope: ['string', 'constant.character', 'punctuation.definition.string'], settings: { foreground: c.string } },
    { scope: ['constant.numeric', 'constant.language', 'entity.name.type.enum'], settings: { foreground: c.number } },
    { scope: ['keyword', 'storage', 'keyword.other'], settings: { foreground: c.keyword } },
    { scope: ['keyword.operator', 'punctuation', 'meta.brace'], settings: { foreground: c.dim } },
    { scope: ['entity.name.function', 'support.function', 'entity.name.function.macro'], settings: { foreground: c.call } },
    { scope: ['entity.name.type', 'support.type', 'entity.name.section', 'support.type.property-name'], settings: { foreground: c.type } },
  ],
});

export const codeLight = theme('oracle-thin-light', 'light', {
  back: '#ffffff', text: '#17171b', dim: '#75767f', comment: '#80818b',
  keyword: '#b04318', string: '#4d6a14', number: '#4d6a14', call: '#1c5c8a', type: '#17171b',
});
export const codeDark = theme('oracle-thin-dark', 'dark', {
  back: '#1f1f25', text: '#e9e9ef', dim: '#9695a3', comment: '#83828f',
  keyword: '#ff9f78', string: '#b9cf7c', number: '#b9cf7c', call: '#8fc4ec', type: '#e9e9ef',
});
