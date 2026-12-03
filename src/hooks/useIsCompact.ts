import { useMediaQuery } from '@mantine/hooks';

/** True at or below `maxWidth` px. Evaluated synchronously so the first paint is already right. */
export function useIsCompact(maxWidth = 900): boolean {
  return useMediaQuery(`(max-width: ${maxWidth}px)`, false, { getInitialValueInEffect: false });
}

/** Phone-sized screens, where tables turn into stacked cards. */
export const PHONE_WIDTH = 640;
