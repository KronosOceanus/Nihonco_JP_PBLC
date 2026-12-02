import { useEffect, useState } from "react";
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

const japanese = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー]/u;

export function JapaneseText({
  text,
  ruby = [],
  showFurigana,
  onLookup,
}: {
  text: string;
  ruby?: readonly RubySpan[];
  showFurigana: boolean;
  onLookup?: (query: string) => void;
}) {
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

  const annotations = showFurigana
    ? locate(text, ruby.filter((span) => span.text), (span) => span.text).filter(({ part }) => part.reading)
    : [];
  let annotationIndex = 0;
  const renderRange = ({ start, end }: TextRange) => {
    const segments = [];
    let cursor = start;
    while (annotationIndex < annotations.length && annotations[annotationIndex].start < end) {
      const annotation = annotations[annotationIndex++];
      if (annotation.start < cursor || annotation.end > end) continue;
      segments.push(text.slice(cursor, annotation.start));
      segments.push(
        <ruby key={annotation.start}>
          {text.slice(annotation.start, annotation.end)}
          <rt>{annotation.part.reading}</rt>
        </ruby>,
      );
      cursor = annotation.end;
    }
    segments.push(text.slice(cursor, end));
    return segments;
  };

  if (!onLookup) return <span lang="ja">{renderRange({ start: 0, end: text.length })}</span>;
  const tokens = segmentation?.text === text ? segmentation.tokens : [];
  const words = locate(text, tokens, (token) => token.surface)
    .filter(({ part }) => japanese.test(part.surface) &&
      !(part.pos === "未知語" && part.surface === text));
  const ranges = words.length ? words : locate(
    text,
    ruby.flatMap((span) => span.reading ? [span.text] :
      span.text.match(/[\p{Script=Han}]+|[\p{Script=Katakana}ー]+|[\p{Script=Hiragana}]+/gu) ?? []),
    (word) => word,
  );
  let end = 0;
  return (
    <span lang="ja">
      {ranges.map(({ start, end: wordEnd }) => {
        const gap = renderRange({ start: end, end: start });
        end = wordEnd;
        const word = text.slice(start, wordEnd);
        return (
          <span key={start}>
            {gap}
            <span role="button" tabIndex={0} className="pet-word" aria-label={`查词 ${word}`}
              onClick={() => onLookup(word)}
              onKeyDown={(event) => {
                if (event.key === "Enter" || event.key === " ") {
                  event.preventDefault();
                  onLookup(word);
                }
              }}>
              {renderRange({ start, end: wordEnd })}
            </span>
          </span>
        );
      })}
      {renderRange({ start: end, end: text.length })}
    </span>
  );
}
