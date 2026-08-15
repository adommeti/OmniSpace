import { Badge } from "@/components/ui/badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

interface PlaceholderPageProps {
  title: string;
  description: string;
  phase: string;
}

/** Temporary content for features not yet implemented. Removed as phases land. */
export function PlaceholderPage({ title, description, phase }: PlaceholderPageProps) {
  return (
    <section aria-labelledby="placeholder-title" className="mx-auto max-w-3xl">
      <Card>
        <CardHeader>
          <div className="flex items-center justify-between gap-2">
            <CardTitle id="placeholder-title">{title}</CardTitle>
            <Badge variant="outline">Planned: {phase}</Badge>
          </div>
          <CardDescription>{description}</CardDescription>
        </CardHeader>
        <CardContent className="text-muted-foreground text-sm">
          This area is scaffolded but not yet implemented.
        </CardContent>
      </Card>
    </section>
  );
}
