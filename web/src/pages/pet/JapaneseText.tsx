import { Fragment, useEffect, useState, type ReactNode } from "react";
import { commands, type RubySpan, type Token } from "../../bindings";

interface TextRange {
  start: number;
  end: number;
}

function locate<T>(text: string, parts: readonly T[], surface: (part: T) => string) {
  let end = 0;
  return parts.flatMap((part) => {
    const value = surface(part);
    const start = text.indexOf(value, end);
    if (start < 0 || !value) return [];
    end = start + value.length;
    return [{ part, start, end }];
  });
}

// Preserve the original text between matched spans, including punctuation and whitespace.
function renderSlices<T extends TextRange>(
  start: number, end: number, spans: readonly T[],
  plain: (start: number, end: number) => ReactNode,
  matched: (span: T, start: number, end: number) => ReactNode,
) {
  const nodes: ReactNode[] = [];
  let cursor = start;
  for (const span of spans) {
    if (span.end <= start) continue;
    if (span.start >= end) break;
    const left = Math.max(start, span.start);
    const right = Math.min(end, span.end);
    if (cursor < left) nodes.push(<Fragment key={`gap-${cursor}`}>{plain(cursor, left)}</Fragment>);
    nodes.push(<Fragment key={left}>{matched(span, left, right)}</Fragment>);
    cursor = right;
  }
  if (cursor < end) nodes.push(<Fragment key={`gap-${cursor}`}>{plain(cursor, end)}</Fragment>);
  return nodes;
}

const japanese = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー]/u;
type Props = {
  text: string;
  ruby?: readonly RubySpan[];
  showFurigana: boolean;
  onLookup?: (query: string) => void;
};

export function JapaneseText(props: Props) {
  const { text, onLookup } = props;
  const [segmentation, setSegmentation] = useState<{ text: string; tokens: Token[] }>();
  const interactive = !!onLookup;
  useEffect(() => {
    if (!interactive) return;
    let active = true;
    void commands.tokenizeJp(text).then((tokens) => {
      if (active) setSegmentation({ text, tokens });
    }).catch(() => {
      // The supplied ruby and script boundaries still work if tokenization fails.
    });
    return () => { active = false; };
  }, [interactive, text]);
  return <JapaneseTextContent {...props} tokens={segmentation?.text === text ? segmentation.tokens : []} />;
}

export function JapaneseTextContent({ text, ruby = [], showFurigana, onLookup, tokens }: Props & {
  tokens: readonly Token[];
}) {
  const slice = (start: number, end: number) => text.slice(start, end);
  const annotations = showFurigana
    ? locate(text, ruby, (span) => span.text).filter(({ part }) => part.reading)
    : [];
  type Annotation = (typeof annotations)[number];
  const annotate = (span: Annotation, base: ReactNode) => <ruby>{base}<rt>{span.part.reading}</rt></ruby>;
  const withRuby = (start: number, end: number) => renderSlices(start, end, annotations, slice,
    (span, left, right) => annotate(span, slice(left, right)));
  if (!onLookup) return <span lang="ja">{withRuby(0, text.length)}</span>;

  const words = locate(text, tokens, (token) => token.surface).filter(({ part }) =>
    japanese.test(part.surface) && !(part.pos === "未知語" && part.surface === text));
  const lookups: TextRange[] = words.length ? words : locate(text,
    ruby.flatMap((span) => span.reading ? [span.text] :
      span.text.match(/[\p{Script=Han}]+|[\p{Script=Katakana}ー]+|[\p{Script=Hiragana}]+/gu) ?? []),
    (word) => word);
  const withLookups = (start: number, end: number, base: typeof withRuby | typeof slice) =>
    renderSlices(start, end, lookups, base, (token, left, right) => {
      const word = slice(token.start, token.end);
      return <span role="button" tabIndex={left === token.start ? 0 : -1} className="pet-word" aria-label={`查词 ${word}`}
        onClick={() => onLookup(word)}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            onLookup(word);
          }
        }}>{base(left, right)}</span>;
    });

  // Most words can wrap their own ruby. A reading that crosses a lookup boundary
  // must wrap the clickable words instead, so the compound has exactly one <rt>.
  const boundaries = new Set(lookups.flatMap((word) => [word.start, word.end]));
  const crossing = annotations.filter((span) => {
    for (let i = span.start + 1; i < span.end; i++) if (boundaries.has(i)) return true;
    return false;
  });
  return <span lang="ja">{renderSlices(0, text.length, crossing,
    (start, end) => withLookups(start, end, withRuby),
    (span, start, end) => annotate(span, withLookups(start, end, slice)))}</span>;
}
