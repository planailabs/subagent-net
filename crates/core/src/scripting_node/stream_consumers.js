// node 22.23.3's lib/stream/consumers.js (MIT, Node.js contributors), its comments left out and its code on node's own lines (frames give node's line and column).

const {
  JSONParse,
} = primordials;

const {
  TextDecoder,
} = require('internal/encoding');

const {
  Blob,
} = require('internal/blob');

const {
  Buffer,
} = require('buffer');











async function blob(stream) {
  const chunks = [];
  for await (const chunk of stream)
    chunks.push(chunk);
  return new Blob(chunks);
}





async function arrayBuffer(stream) {
  const ret = await blob(stream);
  return ret.arrayBuffer();
}





async function buffer(stream) {
  return Buffer.from(await arrayBuffer(stream));
}





async function text(stream) {
  const dec = new TextDecoder();
  let str = '';
  for await (const chunk of stream) {
    if (typeof chunk === 'string')
      str += chunk;
    else
      str += dec.decode(chunk, { stream: true });
  }


  str += dec.decode(undefined, { stream: false });
  return str;
}





async function json(stream) {
  const str = await text(stream);
  return JSONParse(str);
}

module.exports = {
  arrayBuffer,
  blob,
  buffer,
  text,
  json,
};
