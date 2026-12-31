import React, { memo, useId } from 'react';
import ReactMarkdown, { type Components } from 'react-markdown';
import remarkCjkFriendly from 'remark-cjk-friendly';
import remarkGfm from 'remark-gfm';

type HastNode = {
  type: string;
  tagName?: string;
  value?: string;
  properties?: Record<string, unknown>;
  children?: HastNode[];
};

const text = (value: string): HastNode => ({ type: 'text', value });

// Replies are untrusted: raw HTML stays visible as text and only <br> works. Images become links,
// because loading one would tell its server that this chat was opened.
function rehypeUntrusted() {
  const walk = (parent: HastNode, inLink: boolean) => {
    parent.children = parent.children?.flatMap((node): HastNode[] => {
      if (node.type === 'raw') {
        const parts = (node.value ?? '').split(/<br\s*\/?>/i)
          .flatMap((part, index) => index ? [{ type: 'element', tagName: 'br', properties: {}, children: [] }, text(part)] : [text(part)]);
        return parent.type === 'root' ? [{ type: 'element', tagName: 'p', properties: {}, children: parts }] : parts;
      }
      if (node.tagName === 'img') {
        const src = String(node.properties?.src ?? '');
        const label = [text(String(node.properties?.alt || src))];
        return inLink || !src ? label : [{ type: 'element', tagName: 'a', properties: { href: src }, children: label }];
      }
      walk(node, inLink || node.tagName === 'a');
      return [node];
    });
  };
  return (tree: unknown) => walk(tree as HastNode, false);
}

const components: Components = {
  // react-markdown empties unsafe addresses (javascript:); footnote links stay on the page.
  a: ({ node, ...props }) => {
    if (!props.href) return <span>{props.children}</span>;
    return props.href.startsWith('#') ? <a {...props} /> : <a {...props} target="_blank" rel="noreferrer" />;
  },
  table: ({ node, ...props }) => <div className="chatMarkdownTable"><table {...props} /></div>,
};

function displayChatContent(content: string) {
  return content.replace(/data:[^\s;]+\/[^\s;]+;base64,[A-Za-z0-9+/=]+/g, '[base64 attachment data hidden in chat view]');
}

// memo: while a reply streams, the earlier messages are not parsed again.
export const MarkdownView = memo(function MarkdownView({ content }: { content: string }) {
  const id = useId();
  return (
    <div className="chatMarkdown">
      <ReactMarkdown
        // singleTilde off: "10~20" is a range, not strikethrough.
        remarkPlugins={[[remarkGfm, { singleTilde: false }], remarkCjkFriendly]}
        remarkRehypeOptions={{ clobberPrefix: `${id}-` }}
        rehypePlugins={[rehypeUntrusted]}
        components={components}
      >
        {displayChatContent(content)}
      </ReactMarkdown>
    </div>
  );
});
