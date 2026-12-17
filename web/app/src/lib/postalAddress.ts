/** A mailing address as Bomcad keeps it: the street (a second line after a line break), city, state and ZIP. */
export interface PostalAddress {
  street: string;
  city: string;
  state: string;
  postalCode: string;
  /** Left out for the United States. */
  country?: string;
}

export const blankAddress = (): PostalAddress => ({ street: "", city: "", state: "", postalCode: "" });

const domestic = (country = "") => !country.trim() || /^(us|usa|united states( of america)?)$/i.test(country.trim());

/** A US ZIP code with the leading zeros a spreadsheet took from it, as 02134 or 02110-1234. */
export function zipCode(code: string, country?: string) {
  const digits = code.trim();
  if (!domestic(country)) return digits;
  if (/^\d{3,4}$/.test(digits)) return digits.padStart(5, "0");
  if (/^\d{7,8}$/.test(digits)) return `${digits.slice(0, -4).padStart(5, "0")}-${digits.slice(-4)}`;
  return digits;
}

/** The lines an envelope shows under the name: the street, then city, state and ZIP, then any other country. */
export function postalLines({ street = "", city = "", state = "", postalCode = "", country = "" }: Partial<PostalAddress>) {
  const place = [city.trim(), [state.trim(), zipCode(postalCode, country)].filter(Boolean).join(" ")].filter(Boolean).join(", ");
  return [...street.split("\n"), place, domestic(country) ? "" : country].map(line => line.trim()).filter(Boolean);
}

/** Whether the address names a street and a city, enough to send mail to. */
export const mailable = ({ street = "", city = "" }: Partial<PostalAddress>) => Boolean(street.trim() && city.trim());
