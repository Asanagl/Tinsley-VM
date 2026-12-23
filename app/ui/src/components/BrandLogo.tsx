import React from 'react';

interface BrandLogoProps {
  size?: 'md' | 'sm';
  className?: string;
}

/**
 * Tinsley-VM geometric lab-frame "T" mark with cobalt dot accent:
 * adapts cleanly between Paper & Cobalt Atelier (light) and Midnight Coat & Brass (dark).
 */
export const BrandLogo: React.FC<BrandLogoProps> = React.memo(({ size = 'md', className }) => {
  const markClass = size === 'sm' ? 'brand-mark brand-mark-sm' : 'brand-mark';

  return (
    <div
      className={className ? `${markClass} ${className}` : markClass}
      data-testid={size === 'sm' ? 'brand-logo-sm' : 'brand-logo'}
      aria-hidden="true"
    >
      <svg
        width="100%"
        height="100%"
        viewBox="0 0 128 128"
        fill="none"
        xmlns="http://www.w3.org/2000/svg"
      >
        <rect
          x="4"
          y="4"
          width="120"
          height="120"
          rx="26"
          fill="var(--accent-primary)"
          stroke="var(--border-strong)"
          strokeWidth="4"
        />
        <rect
          x="24"
          y="24"
          width="80"
          height="80"
          rx="12"
          fill="none"
          stroke="var(--accent-primary-fg)"
          strokeWidth="5.5"
          strokeOpacity="0.46"
        />
        <path
          d="M41 46H87M64 46V89"
          stroke="var(--accent-primary-fg)"
          strokeWidth="10"
          strokeLinecap="square"
        />
        <circle cx="85" cy="83" r="10.5" fill="var(--brand-dot)" />
      </svg>
    </div>
  );
});

BrandLogo.displayName = 'BrandLogo';
