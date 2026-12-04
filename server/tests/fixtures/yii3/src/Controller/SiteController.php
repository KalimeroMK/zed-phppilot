<?php

declare(strict_types=1);

namespace App\Controller;

use Yiisoft\Router\UrlGeneratorInterface;

final class SiteController
{
    public function index(UrlGeneratorInterface $urlGenerator): string
    {
        return $urlGenerator->generate('blog/index');
    }
}
