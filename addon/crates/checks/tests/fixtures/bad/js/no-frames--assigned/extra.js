let w;
export const get = (f) => { ({ contentWindow: w } = f); return w; };
