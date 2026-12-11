import type { Metadata, Viewport } from "next";
import { JetBrains_Mono } from "next/font/google";
import "./globals.css";

const mono = JetBrains_Mono({
  subsets: ["latin"],
  weight: ["400", "700"],
  variable: "--font-mono",
});

export const metadata: Metadata = {
  title: {
    default: "sensei — record audio, use stored secrets, and keep notes",
    template: "%s — sensei",
  },
  description:
    "Sensei records macOS audio into a WAV, keeps files and text in 1Password, and keeps markdown notes in the Notes app.",
};

export const viewport: Viewport = {
  themeColor: "#0b0f0c",
};

export default function RootLayout({ children }: { children: React.ReactNode }) {
  return (
    <html lang="en" className={mono.variable}>
      <body>{children}</body>
    </html>
  );
}
