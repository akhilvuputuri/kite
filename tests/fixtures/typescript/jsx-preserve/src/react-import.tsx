// JSX counts as a use of React, so tsc keeps this import even without verbatimModuleSyntax.
import React from "react";
import { label } from "./util.js";

export const Tagged = <p title='quote " inside' data-script="</script>">{label}</p>;
export const Spread = (props: Record<string, unknown>) => <input {...props} disabled />;
