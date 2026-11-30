/**
 * NO_COLOR-aware Ink primitives.
 *
 * Ink emits bold/dim SGR even when colour values are empty, so screens must
 * not import raw `Box`/`Text` from Ink when NO_COLOR is honoured by the
 * semantic palette.
 */
import { Box as InkBox, Text as InkText } from "ink";
import type { ComponentProps } from "react";

export function noColorRequested(): boolean {
  return Boolean(process.env.NO_COLOR && process.env.NO_COLOR !== "0");
}

export function Text({
  bold,
  dimColor,
  italic,
  underline,
  strikethrough,
  inverse,
  color,
  backgroundColor,
  ...rest
}: ComponentProps<typeof InkText>) {
  if (noColorRequested()) return <InkText {...rest} />;
  return (
    <InkText
      bold={bold}
      dimColor={dimColor}
      italic={italic}
      underline={underline}
      strikethrough={strikethrough}
      inverse={inverse}
      color={color}
      backgroundColor={backgroundColor}
      {...rest}
    />
  );
}

export function Box({ borderColor, ...rest }: ComponentProps<typeof InkBox>) {
  if (noColorRequested()) return <InkBox {...rest} />;
  return <InkBox borderColor={borderColor} {...rest} />;
}
