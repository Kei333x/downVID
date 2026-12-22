import type { ReactNode } from "react";
import { useSettings } from "./api";

interface RemoteImageProps {
  src: string;
  className: string;
  /** Shown instead of the image when it must not be loaded. */
  fallback?: ReactNode;
}

/**
 * Decorative image from a video site. The interface connects directly, not through the proxy in
 * Settings: with a proxy (or before the settings are known) nothing is loaded, so that the site
 * does not see the user's real address.
 */
export function RemoteImage({ src, className, fallback = null }: RemoteImageProps) {
  const { data } = useSettings();
  if (data === undefined || data.proxy) return fallback;
  return <img src={src} alt="" loading="lazy" referrerPolicy="no-referrer" className={className} />;
}
