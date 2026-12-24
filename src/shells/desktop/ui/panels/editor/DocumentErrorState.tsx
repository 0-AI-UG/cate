import { Button } from '../../kernel/interaction'

export function DocumentErrorState({ message, onRetry }: { message: string; onRetry: () => void }) {
  return (
    <div className="flex-1 flex flex-col items-center justify-center bg-surface-4 gap-2 p-4 text-center">
      <span className="text-danger text-sm">{message}</span>
      <Button size="sm" onClick={onRetry}>Try Again</Button>
    </div>
  )
}
