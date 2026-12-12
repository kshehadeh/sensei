import type { ReactNode } from "react";

export const REPO = "https://github.com/kshehadeh/sensei";

export type Line = string | { c: string } | { out: string };

export function Term({ lines }: { lines: Line[] }) {
  return (
    <pre className="term">
      {lines.map((line, i) => {
        if (line === "") {
          return <div key={i}>{"\u00a0"}</div>;
        }
        if (typeof line === "string") {
          return (
            <div key={i} className="ps">
              {line}
            </div>
          );
        }
        if ("c" in line) {
          return (
            <div key={i} className="c">
              # {line.c}
            </div>
          );
        }
        return (
          <div key={i} className="out">
            {line.out}
          </div>
        );
      })}
    </pre>
  );
}

export function Shot({ src, alt, caption }: { src: string; alt: string; caption: string }) {
  return (
    <figure className="shot">
      <img src={src} alt={alt} width={900} loading="lazy" />
      <figcaption>{caption}</figcaption>
    </figure>
  );
}

export function Keys({ rows }: { rows: [string, string][] }) {
  return (
    <table>
      <thead>
        <tr>
          <th>key</th>
          <th>action</th>
        </tr>
      </thead>
      <tbody>
        {rows.map(([key, desc]) => (
          <tr key={key}>
            <td>
              <code>{key}</code>
            </td>
            <td>{desc}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

const NAV = [
  ["home", "/"],
  ["recording", "/recording"],
  ["secrets", "/secrets"],
  ["notes", "/notes"],
  ["memory", "/memory"],
] as const;

export function Shell({
  current,
  title,
  children,
}: {
  current: (typeof NAV)[number][0];
  title: string;
  children: ReactNode;
}) {
  return (
    <main className="window">
      <div className="titlebar" aria-hidden="true">
        <span className="dot r" />
        <span className="dot y" />
        <span className="dot g" />
        <span className="title">{title}</span>
      </div>
      <div className="screen">
        <nav className="menu" aria-label="Pages">
          {NAV.map(([label, href]) => (
            <a key={label} href={href} className={current === label ? "here" : undefined} aria-current={current === label ? "page" : undefined}>
              {label}
            </a>
          ))}
          <a href={REPO}>github</a>
        </nav>
        {children}
      </div>
    </main>
  );
}

export function Prompt({ command }: { command: string }) {
  return (
    <div className="prompt-line">
      <span className="user">you@machine</span>:~$ {command}
      <span className="cursor" />
    </div>
  );
}
