/** @type {import('tailwindcss').Config} */
export default {
  content: ["./index.html", "./src/**/*.{ts,tsx}"],
  theme: {
    extend: {
      colors: {
        m3: {
          surface: "#111113",
          "surface-low": "#18181b",
          container: "#1e1e22",
          "container-high": "#26262b",
          "container-highest": "#2f2f36",
          outline: "rgba(255,255,255,0.09)",
          "on-surface": "#f4f4f5",
          "on-variant": "#a1a1aa",
          tonal: "#2b2b31",
          primary: "#e4e4e7",
          "on-primary": "#111113",
        },
      },
      fontFamily: {
        sans: ['"Segoe UI Variable"', '"Segoe UI"', "Inter", "system-ui", "sans-serif"],
      },
    },
  },
  plugins: [],
};
