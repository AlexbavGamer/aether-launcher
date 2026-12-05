import { Search } from "lucide-react";

export function SearchInput({
  value,
  onChange,
  placeholder,
}: {
  value: string;
  onChange: (value: string) => void;
  placeholder: string;
}) {
  return (
    <div style={{ position: "relative", flex: 1, minWidth: 200 }}>
      <Search
        size={16}
        style={{ position: "absolute", left: 12, top: 13, color: "#a1a1aa" }}
      />
      <input
        type="search"
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        aria-label={placeholder}
        style={{ width: "100%", paddingLeft: 36 }}
      />
    </div>
  );
}
