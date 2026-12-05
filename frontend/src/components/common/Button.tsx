import type { ButtonHTMLAttributes, ReactNode } from "react";

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "primary" | "default" | "danger";
  size?: "default" | "small";
  children: ReactNode;
}

export function Button({
  variant = "default",
  size = "default",
  children,
  className,
  ...props
}: ButtonProps & { className?: string }) {
  const cls = [
    "btn",
    variant === "primary" ? "btn-primary" : "",
    variant === "danger" ? "btn-danger" : "",
    size === "small" ? "btn-small" : "",
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");
  return (
    <button type="button" className={cls} {...props}>
      {children}
    </button>
  );
}
