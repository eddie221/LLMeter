import '@fontsource/ibm-plex-sans/400.css';
import '@fontsource/ibm-plex-sans/500.css';
import '@fontsource/ibm-plex-sans/600.css';
import '@fontsource/ibm-plex-mono/400.css';
import '@fontsource/ibm-plex-mono/500.css';
import '@fontsource/barlow-condensed/500.css';
import '@fontsource/barlow-condensed/600.css';
import { createTheme, type CSSVariablesResolver, type MantineColorsTuple } from '@mantine/core';

// Style A "Instrument": amber readouts on graphite. Keep in step with the tokens in styles/base.css.
const amber: MantineColorsTuple = ['#fff8eb', '#ffefcc', '#ffe0a0', '#ffd075', '#ffc25a', '#ffb547', '#e89f33', '#c98626', '#a66c1c', '#7d5014'];
const graphite: MantineColorsTuple = ['#e6e8eb', '#b8bec7', '#9aa1ab', '#5c636e', '#3a414b', '#22262c', '#181b20', '#111316', '#0e1013', '#0c0e10'];
const cyan: MantineColorsTuple = ['#e8f8fc', '#c9eef6', '#a3e2ef', '#7fd5e8', '#6ccee4', '#5cc8e0', '#45b0c8', '#3596ab', '#277a8c', '#1b5d6b'];

export const theme = createTheme({
  primaryColor: 'amber',
  primaryShade: 5,
  autoContrast: true,
  luminanceThreshold: 0.35,
  colors: { amber, dark: graphite, blue: amber, cyan },
  fontFamily: "'IBM Plex Sans', ui-sans-serif, system-ui, -apple-system, sans-serif",
  fontFamilyMonospace: "'IBM Plex Mono', ui-monospace, SFMono-Regular, Menlo, monospace",
  headings: {
    fontFamily: "'Barlow Condensed', 'Avenir Next Condensed', 'Arial Narrow', sans-serif",
    fontWeight: '600',
    sizes: {
      h1: { fontSize: '32px', lineHeight: '1.05' },
      h2: { fontSize: '24px', lineHeight: '1.1' },
      h3: { fontSize: '20px', lineHeight: '1.15' },
      h4: { fontSize: '17px', lineHeight: '1.2' },
    },
  },
  defaultRadius: 'sm',
  radius: { xs: '4px', sm: '6px', md: '8px', lg: '10px', xl: '14px' },
  components: {
    Button: { defaultProps: { radius: 'sm' } },
    Modal: { defaultProps: { radius: 'lg', overlayProps: { backgroundOpacity: 0.7, blur: 2 } }, classNames: { title: 'modalTitle', header: 'modalHeader' } },
    Card: { defaultProps: { radius: 'lg' } },
    Badge: { defaultProps: { radius: 'xs' } },
  },
});

// Mantine derives dark-scheme "light"/"subtle" text colors from shade (primaryShade - 5), which is
// shade 0 (near white) with primaryShade 5. Point them at shade 4 so red stays red, amber stays amber.
const paletteNames = ['dark', 'gray', 'red', 'pink', 'grape', 'violet', 'indigo', 'blue', 'cyan', 'teal', 'green', 'lime', 'yellow', 'orange', 'amber'];
export const cssVariablesResolver: CSSVariablesResolver = () => ({
  variables: {},
  light: {},
  dark: Object.fromEntries(paletteNames.flatMap((name) => [
    [`--mantine-color-${name}-light-color`, `var(--mantine-color-${name}-4)`],
    [`--mantine-color-${name}-text`, `var(--mantine-color-${name}-4)`],
    [`--mantine-color-${name}-outline`, `var(--mantine-color-${name}-5)`],
  ])),
});
