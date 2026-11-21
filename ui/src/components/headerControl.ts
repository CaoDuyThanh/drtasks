/**
 * The controls of the header row (Time range, Project and the custom dates) are one family: a label
 * to the LEFT of its field, the same field height, width, border, radius and focus ring (the `Select`
 * and `Input` components), on one aligned row. They share these classes so they cannot drift apart.
 */
export const HEADER_GROUP = "flex items-center gap-2";
/** On a phone each control is on a row of its own: a minimum width lines the fields up under each other. */
export const HEADER_LABEL = "min-w-[4.5rem] whitespace-nowrap text-xs font-medium text-muted-foreground sm:min-w-0";
/** A select of the header row. */
export const HEADER_SELECT = "h-8 w-auto min-w-[9rem] py-0 text-sm";
/** A date input of the header row: the same height and look as the select, as wide as a date needs. */
export const HEADER_DATE = "h-8 w-[9.5rem] py-0 text-sm";
